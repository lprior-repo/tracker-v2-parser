mod capture;
mod dedicated;
mod pace;
mod parallel;
mod profile;
pub(super) mod public;
mod queue;
pub mod recovery;

use super::worker::connect;
use anyhow::{Context as _, Result, ensure};
use chromiumoxide::{Browser, Page, browser::BrowserConfig};
use futures::TryStreamExt;
use restate_sdk::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::{net::Ipv4Addr, path::PathBuf, sync::Arc, time::Duration};
use tokio::{
    net::TcpListener,
    sync::Mutex,
    time::{sleep, timeout},
};

#[derive(clap::Args, Debug)]
pub struct Args {
    #[arg(long)]
    project_env: Option<PathBuf>,
    #[arg(long)]
    captures: Option<PathBuf>,
    #[arg(long)]
    port: Option<u16>,
    #[arg(long)]
    attach_chrome: bool,
    #[command(flatten)]
    dedicated: DedicatedArgs,
    #[arg(long, requires = "attach_chrome")]
    read_directories: bool,
    #[arg(long,requires="approved_in_flight",conflicts_with="read_directories",value_parser=clap::value_parser!(u8).range(2..=10))]
    approved_rps: Option<u8>,
    #[arg(long,requires="approved_rps",value_parser=clap::value_parser!(u8).range(2..=20))]
    approved_in_flight: Option<u8>,
}

#[derive(clap::Args, Debug)]
struct DedicatedArgs {
    #[arg(long,conflicts_with_all=["attach_chrome","sign_in"])]
    headless: bool,
    #[arg(long, requires = "headless")]
    check_browser: bool,
    #[arg(long, conflicts_with_all=["attach_chrome","approved_rps"])]
    sign_in: bool,
}

const START: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><meta http-equiv="x-dns-prefetch-control" content="off"><title>Tracker V2 | Manual sign-in</title>
<style>body{background:#f2f6fa;color:#162f47;font:18px/1.6 -apple-system,BlinkMacSystemFont,sans-serif;margin:0}main{background:white;border-top:6px solid #146950;max-width:640px;margin:10vh auto;padding:38px 52px;box-shadow:0 4px 24px #16324f12}b{color:#146950;letter-spacing:.12em;font-size:13px}h1{font-size:32px;line-height:1.2}a{display:inline-block;padding:12px 20px;border-radius:7px;background:#146950;color:white;text-decoration:none;font-weight:600}small{color:#52647a;display:block;margin-top:22px}</style></head><body><main>
<b>TRACKER V2 &nbsp; / &nbsp; COLLECTION PAUSED</b>
<h1>Sign in to Athletic.net</h1>
<p>When the wait has cleared, open Athletic.net below and sign in on the official site. Leave its home page open in this tab.</p>
<a href="https://www.athletic.net/" rel="noreferrer">Open Athletic.net →</a>
<p>Tell Codex when you are signed in. If the wait message or an access challenge returns, stop there and report it.</p>
<small>This window uses a temporary browser profile. Keep it open. No automatic refresh or sign-in. Never paste a password or session cookie into chat.</small></main></body></html>"#;

enum Client {
    Owned { browser: Box<Browser>, login: Page },
    Attached(Box<profile::Profile>),
}
struct Live {
    extra: Vec<profile::Profile>,
    client: Client,
    captures: PathBuf,
}
struct AthleticSignedBrowser {
    live: Arc<Mutex<Live>>,
}

async fn status() -> Result<Value> {
    let mut db = connect().await?;
    let value = queue::status(&mut db).await?;
    db.close().await?;
    Ok(value)
}
fn persist(captures: &std::path::Path, url: &str, receipt: &Value) -> Result<()> {
    let encoded = serde_json::to_vec(receipt)?;
    ensure!(encoded.len() <= 16_777_216, "Receipt exceeds limit");
    let path = captures.join(format!(
        "track-batch-signed-{:x}.ndjson",
        Sha256::digest(url.as_bytes())
    ));
    let tmp = tempfile::NamedTempFile::new_in(captures)?;
    std::fs::write(tmp.path(), encoded)?;
    tmp.as_file().sync_all()?;
    tmp.persist_noclobber(path)?;
    Ok(())
}
async fn open_trial(live: &Mutex<Live>) -> Result<Value> {
    let mut active = live
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Worker busy"))?;
    let Client::Attached(profile) = &mut active.client else {
        anyhow::bail!("Attached profile required")
    };
    let (receipt, links) = profile.read_open_ranking().await?;
    let mut db = connect().await?;
    let mut tx = db.begin().await?;
    queue::recover_rendered(&mut tx, &receipt, &links).await?;
    persist(&active.captures, queue::TRIAL, &receipt)?;
    drop(active);
    tx.commit().await?;
    db.close().await?;
    Ok(
        json!({"phase":"saved","url":queue::TRIAL,"verified_trial":true,"capture_source":"open_signed_tab","marks":receipt.get("marks").and_then(Value::as_array).map(Vec::len),"rows":receipt.get("rows").and_then(Value::as_array).map(Vec::len),"requests":0}),
    )
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Task {
    Trial,
    ReviewedScript,
    Diagnose,
    Grades,
    Socket,
    Transport,
    Classes,
    Batch,
    Track,
    Next,
}
async fn step(live: &Mutex<Live>, task: Task) -> Result<Value> {
    let trial = task == Task::Trial;
    let mut active = live
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Another page is active"))?;
    let mut db = connect().await?;
    match &active.client {
        Client::Owned { login, .. } => ensure!(
            task == Task::Next && capture::access(login).await? == "signed",
            "Manual sign-in required or invalid trial"
        ),
        Client::Attached(_) if !trial => queue::verified(&mut db).await?,
        Client::Attached(_) => {}
    }
    if task == Task::Next
        && let Client::Attached(client) = &mut active.client
        && let Some(row) = client.menu_step(&mut db).await?
    {
        db.close().await?;
        return Ok(row);
    }
    let (url, state) = if trial {
        queue::trial(&mut db).await?
    } else if task == Task::ReviewedScript {
        queue::reviewed_script(&mut db).await?
    } else if matches!(
        task,
        Task::Diagnose
            | Task::Grades
            | Task::Socket
            | Task::Transport
            | Task::Classes
            | Task::Batch
            | Task::Track
    ) {
        queue::diagnose_xc(
            &mut db,
            match task {
                Task::Classes => queue::CLASS_REVIEW,
                Task::Batch => queue::BATCH_REVIEW,
                Task::Track => queue::TRACK_REVIEW,
                Task::Transport => queue::XHR_REVIEW,
                Task::Socket => queue::SOCKET_REVIEW,
                Task::Grades => queue::GRADE_REVIEW,
                _ => queue::XC_REVIEW,
            },
        )
        .await?
    } else if let Some(job) = queue::next(&mut db).await? {
        job
    } else {
        return Ok(json!({"phase":"empty"}));
    };
    match &active.client {
        Client::Attached(client) if client.continues(&url) => {}
        Client::Attached(_) => sleep(pace::WIRE).await,
        Client::Owned { .. } => sleep(capture::PAGE).await,
    }
    let mut count = 0;
    let captures = active.captures.clone();
    let outcome = match &mut active.client {
        Client::Owned { browser, .. } => capture::collect(browser, &url, &state, &mut count).await,
        Client::Attached(client) => client.collect(&url, &state, &mut count).await,
    }
    .and_then(|(mut receipt, links)| {
        if trial {
            profile::validate(&mut receipt)?;
        }
        if matches!(
            task,
            Task::Diagnose
                | Task::Grades
                | Task::Socket
                | Task::Transport
                | Task::Classes
                | Task::Batch
                | Task::Track
        ) {
            ensure!(
                receipt.get("competition")
                    == Some(&json!(if task == Task::Track { "outdoor" } else { "xc" }))
                    && receipt
                        .get("marks")
                        .and_then(Value::as_array)
                        .is_some_and(|m| !m.is_empty()),
                "Ranking marks missing"
            );
        }
        Ok((receipt, links))
    });
    drop(active);
    checkpoint(db, &captures, &url, &state, count, trial, outcome).await
}
async fn checkpoint(
    mut db: sqlx::PgConnection,
    captures: &std::path::Path,
    url: &str,
    state: &str,
    count: i32,
    trial: bool,
    outcome: Result<(Value, Vec<String>)>,
) -> Result<Value> {
    let reason = outcome
        .as_ref()
        .err()
        .map_or_else(String::new, ToString::to_string);
    let response = if let Ok((receipt, links)) = outcome {
        persist(captures, url, &receipt)?;
        queue::finish(&mut db, url, count, Some(&receipt), &links, state).await?;
        json!({"phase":"saved","url":url,"verified_trial":trial,"marks":receipt.get("marks").and_then(Value::as_array).map(Vec::len),"requests":count,"rows":receipt.get("rows").and_then(Value::as_array).map(Vec::len)})
    } else {
        queue::record_stop(&mut db, url, count, state, &reason).await?;
        json!({"phase":"stopped","url":url,"requests":count,"reason":reason})
    };
    db.close().await?;
    eprintln!("{} | {response}", chrono::Utc::now());
    Ok(response)
}
fn terminal(e: &anyhow::Error) -> HandlerError {
    TerminalError::new(e.to_string()).into()
}

#[restate_sdk::service(
    inactivity_timeout = "15m",
    abort_timeout = "2m",
    idempotency_retention = "30 days",
    invocation_retry_policy(max_attempts = 1, on_max_attempts = "pause")
)]
impl AthleticSignedBrowser {
    #[handler]
    async fn progress(&self, ctx: Context<'_>) -> HandlerResult<Json<Value>> {
        Ok(ctx
            .run(|| async { status().await.map(Json).map_err(|e| terminal(&e)) })
            .name("read-local-coverage")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn trial(&self, ctx: Context<'_>, Json(url): Json<String>) -> HandlerResult<Json<Value>> {
        if url != queue::TRIAL {
            return Err(TerminalError::new("Only the reviewed page 79 is eligible").into());
        }
        let live = self.live.clone();
        Ok(ctx
            .run(move || {
                let session = live.clone();
                async move {
                    step(&session, Task::Trial)
                        .await
                        .map(Json)
                        .map_err(|e| terminal(&e))
                }
            })
            .name("verify-page-79")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn rendered_trial(
        &self,
        ctx: Context<'_>,
        Json(url): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        if url != queue::TRIAL {
            return Err(TerminalError::new("Only exact reviewed page is eligible").into());
        }
        let live = self.live.clone();
        Ok(ctx
            .run(move || {
                let session = live.clone();
                async move {
                    open_trial(&session)
                        .await
                        .map(Json)
                        .map_err(|e| terminal(&e))
                }
            })
            .name("read-open-signed-ranking-without-navigation")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn reviewed_script(
        &self,
        ctx: Context<'_>,
        Json(url): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        if url != queue::XC_REVIEW {
            return Err(TerminalError::new("Only the reviewed XC URL is eligible").into());
        }
        let live = self.live.clone();
        Ok(ctx
            .run(move || {
                let session = live.clone();
                async move {
                    step(&session, Task::ReviewedScript)
                        .await
                        .map(Json)
                        .map_err(|e| terminal(&e))
                }
            })
            .name("reviewed-xc-script-redirect")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn diagnose_xc(
        &self,
        ctx: Context<'_>,
        Json(url): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        let task = match url.as_str() {
            queue::XC_REVIEW => Task::Diagnose,
            queue::GRADE_REVIEW => Task::Grades,
            queue::SOCKET_REVIEW => Task::Socket,
            queue::CLASS_REVIEW => Task::Classes,
            queue::BATCH_REVIEW => Task::Batch,
            queue::TRACK_REVIEW => Task::Track,
            queue::XHR_REVIEW => Task::Transport,
            _ => return Err(TerminalError::new("Only reviewed ranking incidents").into()),
        };
        let live = self.live.clone();
        Ok(ctx
            .run(move || {
                let session = live.clone();
                async move {
                    step(&session, task)
                        .await
                        .map(Json)
                        .map_err(|e| terminal(&e))
                }
            })
            .name("diagnose-rendered-xc-access")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn reconcile_saved(
        &self,
        ctx: Context<'_>,
        Json(key): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        if key != "track344-batch-2-postgres-lock" {
            return Err(TerminalError::new("Only reviewed database incident").into());
        }
        let live = self.live.clone();
        Ok(ctx
            .run(move || {
                let session = live.clone();
                async move {
                    let locked = session
                        .try_lock()
                        .map_err(|_| TerminalError::new("Collector busy"))?;
                    recovery::reconcile(&locked.captures, true)
                        .await
                        .map(Json)
                        .map_err(|e| terminal(&e))
                }
            })
            .name("reconcile-signed-captures")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?)
    }
    #[handler]
    async fn collect(
        &self,
        ctx: Context<'_>,
        Json(limit): Json<usize>,
    ) -> HandlerResult<Json<Value>> {
        if !((1..=50).contains(&limit)
            || matches!(limit, 100 | 200)
                && self.live.try_lock().is_ok_and(|session| match limit {
                    200 => session.extra.len() == 19,
                    _ => (5..=19).contains(&session.extra.len()),
                }))
        {
            return Err(TerminalError::new(
                "Select 1 through 50 monitored pages or 100 with six to twenty slots or 200 with twenty slots",
            )
            .into());
        }
        let mut receipts = vec![];
        while receipts.len() < limit {
            let remaining = limit.saturating_sub(receipts.len());
            let live = self.live.clone();
            let Json(receipt) = ctx
                .run(move || {
                    let session = live.clone();
                    async move {
                        parallel::collect(&session, remaining)
                            .await
                            .map(Json)
                            .map_err(|e| terminal(&e))
                    }
                })
                .name("signed-page-group")
                .retry_policy(RunRetryPolicy::new().max_attempts(1))
                .await?;
            let saved = receipt
                .iter()
                .all(|item| item.get("phase").and_then(Value::as_str) == Some("saved"));
            if receipt.is_empty() || receipt.len() > remaining {
                return Err(TerminalError::new("Invalid group size").into());
            }
            receipts.extend(receipt);
            if !saved {
                break;
            }
        }
        Ok(Json(Value::Array(receipts)))
    }
}

async fn serve(live: Arc<Mutex<Live>>, listener: TcpListener) -> Result<()> {
    let endpoint = Endpoint::builder()
        .bind(AthleticSignedBrowser { live })
        .build();
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    eprintln!(
        "Browser worker ready. Restate endpoint {}. No automated page starts.",
        listener.local_addr()?
    );
    HttpServer::new(endpoint)
        .serve_with_cancel(listener, async move {
            tokio::select! {_=terminate.recv()=>{},_=interrupt.recv()=>{}}
        })
        .await;
    Ok(())
}

pub(super) fn chrome_info() -> Result<(PathBuf, PathBuf, bool)> {
    let binary = dedicated::chrome_binary()?;
    let (profile, ready) = dedicated::profile_ready()?;
    Ok((binary, profile, ready))
}

pub(super) async fn sign_in() -> Result<()> {
    dedicated::sign_in().await
}

pub(super) async fn check_headless_browser(verify_signed_in: bool) -> Result<Value> {
    let (runner, local) = dedicated::Runner::start().await?;
    let result = async {
        let (mut client, _) = parallel::open(None, None, Some(local)).await?;
        if !verify_signed_in {
            return Ok(json!({
                "headless_started": true,
                "signed_in_verified": false,
            }));
        }
        let Client::Attached(profile) = &mut client else {
            anyhow::bail!("Expected isolated browser")
        };
        let mut requests = 0;
        let (page, _) = profile.collect(queue::TRIAL, "", &mut requests).await?;
        let rows = page
            .get("rows")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        ensure!(
            page.get("url") == Some(&json!(queue::TRIAL))
                && page.get("kind") == Some(&json!("ranking"))
                && rows > 0,
            "Signed ranking unavailable in dedicated browser"
        );
        Ok(json!({
            "headless_started": true,
            "signed_in_verified": true,
            "preflight_requests": requests,
            "trial_rows": rows,
        }))
    }
    .await;
    let stop = runner.stop().await;
    result.and_then(|value| stop.map(|()| value))
}

async fn launch_headless(
    approved_rps: Option<u8>,
    approved_in_flight: Option<u8>,
    captures: PathBuf,
    listener: TcpListener,
) -> Result<()> {
    let (runner, local) = dedicated::Runner::start().await?;
    let result = async {
        let (mut client, extra) =
            parallel::open(approved_rps, approved_in_flight, Some(local)).await?;
        let Client::Attached(profile) = &mut client else {
            anyhow::bail!("Expected isolated browser")
        };
        let mut requests = 0;
        let (page, _) = profile.collect(queue::TRIAL, "", &mut requests).await?;
        ensure!(
            page.get("url") == Some(&json!(queue::TRIAL))
                && page.get("kind") == Some(&json!("ranking"))
                && page
                    .get("rows")
                    .and_then(Value::as_array)
                    .is_some_and(|rows| !rows.is_empty()),
            "Signed ranking unavailable in dedicated browser"
        );
        eprintln!("Dedicated browser signed ranking confirmed | preflight requests {requests}");
        serve(
            Arc::new(Mutex::new(Live {
                extra,
                client,
                captures,
            })),
            listener,
        )
        .await
    }
    .await;
    let stop = runner.stop().await;
    result.and(stop)
}
pub async fn run(args: Args) -> Result<()> {
    ensure!(
        matches!(
            (args.approved_rps, args.approved_in_flight),
            (None, None) | (Some(2..=10), Some(2..=8)) | (Some(10), Some(9..=20))
        ),
        "Approved limits must be 2..=10 RPS with 2..=8 slots or 10 RPS with 9..=20 slots"
    );
    ensure!(
        args.approved_rps.is_none() || args.attach_chrome || args.dedicated.headless,
        "Parallel operation requires an attached or dedicated browser"
    );
    if args.dedicated.sign_in {
        return dedicated::sign_in().await;
    }
    if args.dedicated.check_browser {
        let summary = check_headless_browser(false).await?;
        println!("{summary}");
        return Ok(());
    }
    if args.read_directories {
        let mut profile = profile::Profile::open().await?;
        println!(
            "{}",
            timeout(Duration::from_mins(1), profile.directories()).await??
        );
        return Ok(());
    }
    let project_env = args
        .project_env
        .context("--project-env is required for worker execution")?;
    let captures = args
        .captures
        .context("--captures is required for worker execution")?;
    let port = args
        .port
        .context("--port is required for worker execution")?;
    ensure!(captures.is_dir(), "Existing capture directory required");
    let lease = std::fs::File::open(&captures)?;
    lease
        .try_lock()
        .map_err(|_| anyhow::anyhow!("Capture directory already in use or locking unavailable"))?;
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    dotenvy::from_path(&project_env)
        .map_err(|_| anyhow::anyhow!("Local project environment unavailable"))?;
    if args.attach_chrome || args.dedicated.headless {
        eprintln!("{}", status().await?);
        if args.dedicated.headless {
            return launch_headless(
                args.approved_rps,
                args.approved_in_flight,
                captures,
                listener,
            )
            .await;
        }
        let (client, extra) =
            parallel::open(args.approved_rps, args.approved_in_flight, None).await?;
        return serve(
            Arc::new(Mutex::new(Live {
                extra,
                client,
                captures,
            })),
            listener,
        )
        .await;
    }
    manual_browser(captures, listener).await
}
async fn manual_browser(captures: PathBuf, listener: TcpListener) -> Result<()> {
    let profile = tempfile::Builder::new()
        .prefix("tracker-signin-")
        .tempdir()?;
    let config = BrowserConfig::builder()
        .disable_default_args()
        .arg("enable-automation")
        .arg("no-first-run")
        .arg("no-default-browser-check")
        .with_head()
        .viewport(None)
        .respect_https_errors()
        .request_timeout(Duration::from_secs(580))
        .user_data_dir(profile.path())
        .build()
        .map_err(|_| anyhow::anyhow!("Chrome not available"))?;
    let (browser, handler) = Browser::launch(config).await?;
    let mut pump = tokio::spawn(handler.try_for_each(|()| futures::future::ready(Ok(()))));
    let mut db = connect().await?;
    let config = crate::config::Config::parse(include_str!(
        "../../../../config/runs/athletic-high-school-2025-2026.toml"
    ))?;
    queue::setup(&mut db, &captures, config.athletic_seasons).await?;
    eprintln!("{}", queue::status(&mut db).await?);
    db.close().await?;
    let login = browser.new_page("about:blank").await?;
    login.set_content(START).await?;
    login.bring_to_front().await?;
    let label: String = login
        .evaluate_expression("document.title")
        .await?
        .into_value()?;
    ensure!(
        label == "Tracker V2 | Manual sign-in",
        "Landing screen failed"
    );
    let live = Arc::new(Mutex::new(Live {
        extra: vec![],
        client: Client::Owned {
            browser: Box::new(browser),
            login,
        },
        captures,
    }));
    let result = tokio::select! {
        result=serve(live.clone(),listener)=>result,
        done=&mut pump=>{done??;return Ok(())}
    };
    let mut guard = live.lock().await;
    let Client::Owned { browser, .. } = &mut guard.client else {
        anyhow::bail!("Unexpected browser mode")
    };
    timeout(Duration::from_secs(15), browser.close()).await??;
    timeout(Duration::from_secs(15), browser.wait()).await??;
    drop(guard);
    timeout(Duration::from_secs(15), pump).await???;
    profile.close()?;
    result
}
