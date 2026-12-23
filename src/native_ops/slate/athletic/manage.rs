mod plan;

use super::api::parse::ApiScope;
use super::browser;
use super::worker::connect;
use anyhow::{Context, Result, bail, ensure};
use chrono::Utc;
use clap::{Args, Subcommand, ValueEnum};
use futures::TryStreamExt;
use rustix::process::{Pid, Signal, kill_process, kill_process_group};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use std::{
    collections::BTreeSet,
    env,
    ffi::OsString,
    fs::{self, OpenOptions},
    net::{Ipv4Addr, TcpListener},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};
use tokio::{
    process::{Child, Command},
    time::{sleep, timeout},
};

#[derive(Debug, Subcommand)]
pub enum CommandAction {
    Status(StatusArgs),
    Check(CheckArgs),
    SignIn,
    MaterializeCaptures(MaterializeArgs),
    Run(RunArgs),
}

#[derive(Debug, Args)]
pub struct StatusArgs {
    #[arg(long)]
    project_env: Option<PathBuf>,
    #[arg(long)]
    captures: Option<PathBuf>,
    #[arg(long)]
    restate_bin: Option<PathBuf>,
}

#[derive(Debug, Args)]
pub struct CheckArgs {
    #[arg(long)]
    project_env: Option<PathBuf>,
    #[arg(long)]
    restate_bin: Option<PathBuf>,
    #[arg(long)]
    verify_signed_in: bool,
    #[arg(long)]
    skip_browser: bool,
}

#[derive(Debug, Args)]
pub struct MaterializeArgs {
    #[arg(long)]
    project_env: Option<PathBuf>,
    #[arg(long)]
    captures: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
pub enum RunMode {
    Browser,
    Api,
}

#[derive(Debug, Args)]
pub struct RunArgs {
    #[arg(long, default_value = "browser")]
    mode: RunMode,
    #[arg(long, default_value = "all")]
    scope: ApiScope,
    #[arg(long)]
    cookie_file: Option<PathBuf>,
    #[arg(long)]
    proxy: Option<String>,
    #[arg(long)]
    project_env: Option<PathBuf>,
    #[arg(long)]
    captures: PathBuf,
    #[arg(long, default_value_t = 10)]
    rps: u8,
    #[arg(long, default_value_t = 8)]
    in_flight: u8,
    #[arg(long)]
    batch_size: Option<usize>,
    #[arg(long)]
    max_pages: Option<usize>,
    #[arg(long)]
    state_dir: Option<PathBuf>,
    #[arg(long)]
    restate_bin: Option<PathBuf>,
    #[arg(long)]
    worker_bin: Option<PathBuf>,
    #[arg(long)]
    run_id: Option<String>,
    #[arg(long)]
    materialize_missing: bool,
}

struct OwnedProcess {
    child: Child,
    pid: Pid,
    label: &'static str,
}

impl OwnedProcess {
    fn spawn(
        label: &'static str,
        binary: &Path,
        args: &[OsString],
        cwd: &Path,
        log_path: &Path,
        strip_restate_env: bool,
    ) -> Result<Self> {
        let log = OpenOptions::new()
            .create(true)
            .append(true)
            .mode(0o600)
            .open(log_path)?;
        let mut cmd = Command::new(binary);
        cmd.args(args)
            .current_dir(cwd)
            .process_group(0)
            .kill_on_drop(true)
            .stdin(Stdio::null())
            .stdout(log.try_clone()?)
            .stderr(log);
        if strip_restate_env {
            cmd.env("RUST_LOG", "error")
                .env("NO_PROXY", "127.0.0.1,localhost");
            for (key, _) in
                env::vars_os().filter(|(key, _)| key.to_string_lossy().starts_with("RESTATE_"))
            {
                cmd.env_remove(key);
            }
        }
        let child = cmd
            .spawn()
            .with_context(|| format!("Starting {label} ({})", binary.display()))?;
        let pid = Pid::from_raw(i32::try_from(
            child.id().context("Spawned child missing PID")?,
        )?)
        .context("Invalid child PID")?;
        Ok(Self { child, pid, label })
    }

    async fn wait_port(&mut self, port: u16, budget: Duration, log_path: &Path) -> Result<()> {
        let deadline = Instant::now()
            .checked_add(budget)
            .context("Readiness deadline overflow")?;
        loop {
            if let Some(status) = self.child.try_wait()? {
                let tail = read_log_tail(log_path, 4096);
                bail!(
                    "{} exited before binding 127.0.0.1:{port} ({status})\n{tail}",
                    self.label
                );
            }
            if timeout(
                Duration::from_millis(200),
                tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port)),
            )
            .await
            .is_ok_and(|res| res.is_ok())
            {
                return Ok(());
            }
            ensure!(
                Instant::now() < deadline,
                "{} did not bind 127.0.0.1:{port} within {}s\n{}",
                self.label,
                budget.as_secs(),
                read_log_tail(log_path, 4096)
            );
            sleep(Duration::from_millis(200)).await;
        }
    }

    async fn stop_gracefully(&mut self) -> Result<bool> {
        if let Some(status) = self.child.try_wait()? {
            return Ok(status.success());
        }
        let _sent = kill_process(self.pid, Signal::TERM);
        if let Ok(status) = timeout(Duration::from_secs(30), self.child.wait()).await {
            return Ok(status?.success());
        }
        let _killed = kill_process_group(self.pid, Signal::KILL);
        timeout(Duration::from_secs(10), self.child.wait())
            .await
            .context("Timed out waiting for killed child")??;
        Ok(false)
    }
}

impl Drop for OwnedProcess {
    fn drop(&mut self) {
        if self.child.id().is_some()
            && let Err(error) = kill_process_group(self.pid, Signal::KILL)
        {
            tracing::debug!(%error, label = self.label, "owned process group cleanup");
        }
    }
}

struct ManagedProcesses {
    worker: Option<OwnedProcess>,
    restate: Option<OwnedProcess>,
}

impl ManagedProcesses {
    async fn shutdown(&mut self) -> Value {
        let worker_ok = match &mut self.worker {
            Some(proc) => proc.stop_gracefully().await.is_ok_and(|ok| ok),
            None => true,
        };
        let restate_ok = match &mut self.restate {
            Some(proc) => proc.stop_gracefully().await.is_ok_and(|ok| ok),
            None => true,
        };
        self.worker = None;
        self.restate = None;
        json!({"worker_clean": worker_ok, "restate_clean": restate_ok})
    }
}

pub async fn run(command: CommandAction) -> Result<()> {
    match command {
        CommandAction::Status(args) => status(args).await,
        CommandAction::Check(args) => check(args).await,
        CommandAction::SignIn => browser::sign_in().await,
        CommandAction::MaterializeCaptures(args) => materialize_command(args).await,
        CommandAction::Run(args) => Box::pin(orchestrate(args)).await,
    }
}

fn is_executable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

fn find_restate_bin(explicit: Option<&Path>) -> Result<PathBuf> {
    let home = env::var_os("HOME").map(PathBuf::from);
    let path_var = env::var_os("PATH");
    plan::restate_candidates(explicit, home.as_deref(), path_var.as_deref())
        .into_iter()
        .find(|candidate| is_executable(candidate))
        .context(
            "Restate server binary not found (install restate-server-1.7.10 or pass --restate-bin)",
        )
}

fn resolve_project_env(explicit: Option<&Path>) -> Result<PathBuf> {
    if let Some(path) = explicit {
        ensure!(
            path.is_file(),
            "Configured project env not found: {}",
            path.display()
        );
        return Ok(path.to_path_buf());
    }
    [".env.athletic", ".env"]
        .into_iter()
        .map(PathBuf::from)
        .find(|path| path.is_file())
        .context("No .env.athletic or .env file found; pass --project-env")
}

fn default_state_dir() -> Result<PathBuf> {
    let base = if let Some(state_home) = env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        PathBuf::from(state_home)
    } else {
        PathBuf::from(env::var_os("HOME").context("No home directory")?).join(".local/state")
    };
    Ok(base.join("track-scrapper-v2").join("athletic"))
}

fn ensure_dir_0700(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(path)?;
    }
    ensure!(path.is_dir(), "Expected directory at {}", path.display());
    Ok(())
}

fn reserve_ports() -> Result<[u16; 4]> {
    let mut chosen = BTreeSet::new();
    for _ in 0..64 {
        let port = TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?
            .local_addr()?
            .port();
        if port >= 1024 {
            chosen.insert(port);
        }
        if chosen.len() == 4 {
            break;
        }
    }
    chosen
        .into_iter()
        .collect::<Vec<_>>()
        .try_into()
        .map_err(|_| anyhow::anyhow!("Could not reserve four loopback ports"))
}

fn read_log_tail(path: &Path, limit: usize) -> String {
    let Ok(bytes) = fs::read(path) else {
        return String::new();
    };
    let start = bytes.len().saturating_sub(limit);
    bytes.get(start..).map_or_else(String::new, |slice| {
        String::from_utf8_lossy(slice).into_owned()
    })
}

async fn db_status(db: &mut PgConnection) -> Result<Value> {
    let summary: Value = sqlx::query_scalar(
        r"SELECT jsonb_build_object(
            'control', (SELECT jsonb_build_object('phase', phase, 'updated', updated) FROM slate_athletic.browser_control WHERE id = 1),
            'pages', (
                SELECT jsonb_build_object(
                    'pending', count(*) FILTER (WHERE status = 'pending'),
                    'pending_rankings', count(*) FILTER (WHERE status = 'pending' AND url LIKE '%/rankings/list/%'),
                    'pending_teams', count(*) FILTER (WHERE status = 'pending' AND url LIKE '%/team/%'),
                    'running', count(*) FILTER (WHERE status = 'running'),
                    'saved', count(*) FILTER (WHERE status = 'saved'),
                    'blocked', count(*) FILTER (WHERE status = 'blocked'),
                    'review', count(*) FILTER (WHERE status = 'review'),
                    'requests', coalesce(sum(requests), 0),
                    'last_start', max(started),
                    'last_finish', max(finished)
                )
                FROM slate_athletic.browser_pages
            ),
            'ranking_menu', (
                SELECT jsonb_build_object(
                    'pending', count(*) FILTER (WHERE status = 'pending'),
                    'running', count(*) FILTER (WHERE status = 'running'),
                    'resolved', count(*) FILTER (WHERE status = 'resolved'),
                    'review', count(*) FILTER (WHERE status = 'review'),
                    'blocked', count(*) FILTER (WHERE status = 'blocked')
                )
                FROM slate_athletic.ranking_menu
            )
        )",
    )
    .fetch_one(db)
    .await?;
    Ok(summary)
}

fn count_capture_files(dir: &Path) -> Result<Value> {
    if !dir.try_exists()? {
        return Ok(json!({"path": dir, "exists": false, "ndjson_files": 0}));
    }
    let mut count = 0_usize;
    for entry in fs::read_dir(dir)? {
        let name = entry?.file_name();
        if let Some(text) = name.to_str()
            && text.starts_with("track-batch-signed-")
            && text.ends_with(".ndjson")
        {
            count = count.saturating_add(1);
        }
    }
    Ok(json!({"path": dir, "exists": true, "ndjson_files": count}))
}

async fn status(args: StatusArgs) -> Result<()> {
    let (chrome, profile, profile_ready) = browser::chrome_info()?;
    let restate = find_restate_bin(args.restate_bin.as_deref()).ok();
    let project_env = resolve_project_env(args.project_env.as_deref())?;
    dotenvy::from_path(&project_env).map_err(|_| {
        anyhow::anyhow!("Project environment unavailable: {}", project_env.display())
    })?;
    let mut db = connect().await?;
    let db_summary = db_status(&mut db).await?;
    db.close().await?;
    let captures = args
        .captures
        .as_deref()
        .map(count_capture_files)
        .transpose()?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "project_env": project_env,
            "chrome_binary": chrome,
            "profile_dir": profile,
            "profile_ready": profile_ready,
            "restate_binary": restate,
            "captures": captures,
            "database": db_summary,
        }))?
    );
    Ok(())
}

async fn check(args: CheckArgs) -> Result<()> {
    let (chrome, profile, profile_ready) = browser::chrome_info()?;
    let restate = find_restate_bin(args.restate_bin.as_deref())?;
    let project_env = resolve_project_env(args.project_env.as_deref())?;
    dotenvy::from_path(&project_env).map_err(|_| {
        anyhow::anyhow!("Project environment unavailable: {}", project_env.display())
    })?;
    let mut db = connect().await?;
    let phase: String =
        sqlx::query_scalar("SELECT phase FROM slate_athletic.browser_control WHERE id = 1")
            .fetch_one(&mut db)
            .await?;
    db.close().await?;
    let browser_check = if args.skip_browser {
        json!({"skipped": true})
    } else {
        browser::check_headless_browser(args.verify_signed_in).await?
    };
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "ok": true,
            "project_env": project_env,
            "chrome_binary": chrome,
            "profile_dir": profile,
            "profile_ready": profile_ready,
            "restate_binary": restate,
            "browser_control_phase": phase,
            "browser": browser_check,
        }))?
    );
    Ok(())
}

async fn materialize_receipts(db: &mut PgConnection, captures: &Path) -> Result<Value> {
    ensure_dir_0700(captures)?;
    let mut rows = sqlx::query_as::<_, (String, Value)>(
        "SELECT url, receipt FROM slate_athletic.browser_pages WHERE status = 'saved' AND receipt IS NOT NULL ORDER BY url",
    )
    .fetch(db);
    let mut total = 0_usize;
    let mut written = 0_usize;
    let mut already_present = 0_usize;
    while let Some((url, receipt)) = rows.try_next().await? {
        total = total.saturating_add(1);
        let path = captures.join(plan::capture_filename(&url));
        if path.try_exists()? {
            let existing: Value = serde_json::from_slice(&fs::read(&path)?)
                .with_context(|| format!("Parsing existing receipt {}", path.display()))?;
            ensure!(
                existing == receipt,
                "Existing receipt mismatch for {url} at {}",
                path.display()
            );
            already_present = already_present.saturating_add(1);
            continue;
        }
        let encoded = serde_json::to_vec(&receipt)?;
        ensure!(encoded.len() <= 16_777_216, "Receipt exceeds 16 MiB limit");
        let tmp = tempfile::NamedTempFile::new_in(captures)?;
        fs::write(tmp.path(), encoded)?;
        tmp.as_file().sync_all()?;
        tmp.persist_noclobber(&path)?;
        written = written.saturating_add(1);
    }
    Ok(json!({
        "captures": captures,
        "total_saved": total,
        "written": written,
        "already_present": already_present,
    }))
}

async fn materialize_command(args: MaterializeArgs) -> Result<()> {
    let project_env = resolve_project_env(args.project_env.as_deref())?;
    dotenvy::from_path(&project_env).map_err(|_| {
        anyhow::anyhow!("Project environment unavailable: {}", project_env.display())
    })?;
    let mut db = connect().await?;
    let summary = materialize_receipts(&mut db, &args.captures).await?;
    db.close().await?;
    println!("{}", serde_json::to_string_pretty(&summary)?);
    Ok(())
}

fn build_http_client(timeout_dur: Duration) -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(timeout_dur)
        .build()
        .map_err(anyhow::Error::from)
}

async fn wait_restate_ready(
    client: &reqwest::Client,
    admin: &str,
    ingress: &str,
    restate: &mut OwnedProcess,
    log_path: &Path,
) -> Result<()> {
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(90))
        .context("Restate readiness deadline overflow")?;
    for (url, label) in [
        (format!("{admin}/health"), "admin"),
        (format!("{ingress}/restate/health"), "ingress"),
    ] {
        loop {
            if let Some(status) = restate.child.try_wait()? {
                bail!(
                    "restate-server exited during {label} check ({status})\n{}",
                    read_log_tail(log_path, 4096)
                );
            }
            if client
                .get(&url)
                .send()
                .await
                .is_ok_and(|resp| resp.status().is_success())
            {
                break;
            }
            ensure!(
                Instant::now() < deadline,
                "Restate {label} endpoint {url} did not become ready\n{}",
                read_log_tail(log_path, 4096)
            );
            sleep(Duration::from_millis(250)).await;
        }
    }
    Ok(())
}

async fn register_deployment(admin: &str, worker_uri: &str) -> Result<Value> {
    let client = build_http_client(Duration::from_secs(75))?;
    let mut attempt = 0_usize;
    loop {
        attempt = attempt.saturating_add(1);
        match client
            .post(format!("{admin}/deployments"))
            .json(&json!({"uri": worker_uri}))
            .send()
            .await
        {
            Ok(response) => {
                let status = response.status();
                let body: Value = response.json().await?;
                ensure!(
                    status.is_success(),
                    "Restate deployment registration failed HTTP {status}: {body}"
                );
                return Ok(body);
            }
            Err(err) if attempt < 4 => {
                eprintln!("Deployment registration attempt {attempt} failed: {err}; retrying");
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            Err(err) => return Err(err).context("Restate deployment registration"),
        }
    }
}

async fn invoke_collect(
    client: &reqwest::Client,
    ingress: &str,
    service: &str,
    idempotency_key: &str,
    limit: usize,
) -> Result<Value> {
    let response = client
        .post(format!("{ingress}/{service}/collect"))
        .header("idempotency-key", idempotency_key)
        .json(&limit)
        .send()
        .await?;
    let status = response.status();
    let bytes = response.bytes().await?;
    ensure!(
        status.is_success(),
        "Restate collect invocation failed HTTP {status}: {}",
        String::from_utf8_lossy(&bytes)
    );
    serde_json::from_slice(&bytes).context("Decoding Restate collect JSON response")
}

async fn run_batches(
    client: &reqwest::Client,
    ingress: &str,
    service: &str,
    run_id: &str,
    limits: plan::Limits,
    max_pages: Option<usize>,
) -> Result<(&'static str, usize, usize, Option<String>)> {
    let started = Instant::now();
    let mut total_saved = 0_usize;
    let mut batches = 0_usize;
    let mut consecutive_rate_limits = 0_u32;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    while let Some(request_size) = plan::next_batch_size(limits.batch_size, max_pages, total_saved)
    {
        let next_batch = batches.saturating_add(1);
        let key = format!("{run_id}-b{next_batch}");
        let raw = tokio::select! {
            _ = terminate.recv() => {
                eprintln!("Received SIGTERM; stopping before batch {next_batch}");
                return Ok(("interrupted", total_saved, batches, Some("SIGTERM".to_owned())));
            }
            _ = interrupt.recv() => {
                eprintln!("Received SIGINT; stopping before batch {next_batch}");
                return Ok(("interrupted", total_saved, batches, Some("SIGINT".to_owned())));
            }
            result = invoke_collect(client, ingress, service, &key, request_size) => result?,
        };
        batches = next_batch;
        match plan::classify_batch(&raw, request_size)? {
            plan::BatchOutcome::Continue { saved } => {
                consecutive_rate_limits = 0;
                total_saved = total_saved.saturating_add(saved);
                let elapsed = started.elapsed().as_secs_f64().max(0.001);
                let count =
                    u32::try_from(total_saved).map_or_else(|_| f64::from(u32::MAX), f64::from);
                eprintln!(
                    "{} | batch {batches} | +{saved} saved | total {total_saved} | {:.2} pages/s",
                    Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    count / elapsed
                );
            }
            plan::BatchOutcome::QueueEmpty { saved } => {
                total_saved = total_saved.saturating_add(saved);
                eprintln!("Queue empty after +{saved} saved (total {total_saved})");
                return Ok(("queue_empty", total_saved, batches, None));
            }
            plan::BatchOutcome::Stopped { saved, reason } => {
                total_saved = total_saved.saturating_add(saved);
                if reason.contains("429") {
                    let cooldown_secs = if saved > 0 {
                        consecutive_rate_limits = 0;
                        35
                    } else {
                        if consecutive_rate_limits >= 8 {
                            eprintln!(
                                "Scraper stopped after 8 consecutive 0-save 429s (total {total_saved}): {reason}"
                            );
                            return Ok(("stopped", total_saved, batches, Some(reason)));
                        }
                        consecutive_rate_limits = consecutive_rate_limits.saturating_add(1);
                        u64::from(consecutive_rate_limits)
                            .saturating_mul(60)
                            .min(300)
                    };
                    eprintln!(
                        "{} | batch {batches} | +{saved} saved (total {total_saved}) | {reason} | cooling down {cooldown_secs}s (zero_streak={consecutive_rate_limits}/8)",
                        Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
                    );
                    tokio::select! {
                        _ = terminate.recv() => {
                            eprintln!("Received SIGTERM during 429 cooldown");
                            return Ok(("interrupted", total_saved, batches, Some("SIGTERM".to_owned())));
                        }
                        _ = interrupt.recv() => {
                            eprintln!("Received SIGINT during 429 cooldown");
                            return Ok(("interrupted", total_saved, batches, Some("SIGINT".to_owned())));
                        }
                        () = tokio::time::sleep(Duration::from_secs(cooldown_secs)) => {}
                    }
                    continue;
                }
                eprintln!("Scraper stopped after +{saved} saved (total {total_saved}): {reason}");
                return Ok(("stopped", total_saved, batches, Some(reason)));
            }
        }
    }
    Ok(("max_pages_reached", total_saved, batches, None))
}

async fn check_db_ready(captures: &Path, materialize_missing: bool) -> Result<()> {
    let mut db = connect().await?;
    let phase: String =
        sqlx::query_scalar("SELECT phase FROM slate_athletic.browser_control WHERE id = 1")
            .fetch_one(&mut db)
            .await?;
    ensure!(
        matches!(phase.as_str(), "awaiting_manual_sign_in" | "ready"),
        "Database browser_control.phase is '{phase}'; resolve stopped/running state before starting"
    );
    if materialize_missing {
        let mat = materialize_receipts(&mut db, captures).await?;
        eprintln!("Materialized captures: {mat}");
    }
    db.close().await?;
    Ok(())
}

struct RunContext {
    mode: RunMode,
    scope: ApiScope,
    cookie_file: Option<PathBuf>,
    proxy: Option<String>,
    run_id: String,
    run_dir: PathBuf,
    restate_bin: PathBuf,
    worker_bin: PathBuf,
    project_env: PathBuf,
    captures: PathBuf,
    limits: plan::Limits,
    ports: [u16; 4],
    toml_path: PathBuf,
    restate_log: PathBuf,
    worker_log: PathBuf,
}

async fn prepare_run(args: &RunArgs) -> Result<RunContext> {
    let limits = plan::validate_limits(args.rps, args.in_flight, args.batch_size)?;
    let project_env = resolve_project_env(args.project_env.as_deref())?
        .canonicalize()
        .context("Resolving project environment path")?;
    dotenvy::from_path(&project_env).map_err(|_| {
        anyhow::anyhow!("Project environment unavailable: {}", project_env.display())
    })?;
    ensure_dir_0700(&args.captures)?;
    let captures = args
        .captures
        .canonicalize()
        .context("Resolving captures directory")?;
    check_db_ready(&captures, args.materialize_missing).await?;
    let cookie_file = match &args.cookie_file {
        Some(path) => Some(
            path.canonicalize()
                .with_context(|| format!("Resolving cookie file {}", path.display()))?,
        ),
        None => None,
    };
    if args.mode == RunMode::Browser {
        let (_, _, profile_ready) = browser::chrome_info()?;
        ensure!(
            profile_ready,
            "Dedicated AthleticRankings profile not initialized; run `native-ops athletic sign-in` first"
        );
    }
    let restate_bin = find_restate_bin(args.restate_bin.as_deref())?;
    let worker_bin = match &args.worker_bin {
        Some(path) => path.clone(),
        None => env::current_exe().context("Resolving current executable path")?,
    };
    ensure!(
        is_executable(&worker_bin),
        "Worker executable invalid: {}",
        worker_bin.display()
    );
    let state_dir = match &args.state_dir {
        Some(path) => path.clone(),
        None => default_state_dir()?,
    };
    ensure_dir_0700(&state_dir)?;
    let run_id = args
        .run_id
        .clone()
        .unwrap_or_else(|| plan::default_run_id(Utc::now(), std::process::id()));
    let run_dir = state_dir.join(&run_id);
    ensure!(
        !run_dir.try_exists()?,
        "Run state directory already exists: {}",
        run_dir.display()
    );
    ensure_dir_0700(&run_dir)?;
    let restate_data = run_dir.join("restate-data");
    ensure_dir_0700(&restate_data)?;
    let ports = reserve_ports()?;
    let [fabric, admin_port, ingress_port, _] = ports;
    let toml_path = run_dir.join("restate.toml");
    fs::write(
        &toml_path,
        plan::restate_toml(&restate_data, fabric, admin_port, ingress_port)?,
    )?;
    Ok(RunContext {
        mode: args.mode,
        scope: args.scope,
        cookie_file,
        proxy: args.proxy.clone(),
        run_id,
        restate_log: run_dir.join("restate.log"),
        worker_log: run_dir.join("worker.log"),
        run_dir,
        restate_bin,
        worker_bin,
        project_env,
        captures,
        limits,
        ports,
        toml_path,
    })
}

fn build_worker_args(
    ctx: &RunContext,
    worker_port: u16,
) -> (&'static str, &'static str, Vec<OsString>) {
    match ctx.mode {
        RunMode::Browser => (
            "athletic-browser",
            "AthleticSignedBrowser",
            vec![
                OsString::from("athletic-browser"),
                OsString::from("--headless"),
                OsString::from("--project-env"),
                ctx.project_env.as_os_str().to_owned(),
                OsString::from("--captures"),
                ctx.captures.as_os_str().to_owned(),
                OsString::from("--port"),
                OsString::from(worker_port.to_string()),
                OsString::from("--approved-rps"),
                OsString::from(ctx.limits.rps.to_string()),
                OsString::from("--approved-in-flight"),
                OsString::from(ctx.limits.in_flight.to_string()),
            ],
        ),
        RunMode::Api => {
            let mut args = vec![
                OsString::from("athletic-api"),
                OsString::from("--project-env"),
                ctx.project_env.as_os_str().to_owned(),
                OsString::from("--captures"),
                ctx.captures.as_os_str().to_owned(),
                OsString::from("--port"),
                OsString::from(worker_port.to_string()),
                OsString::from("--approved-rps"),
                OsString::from(ctx.limits.rps.to_string()),
                OsString::from("--approved-in-flight"),
                OsString::from(ctx.limits.in_flight.to_string()),
                OsString::from("--scope"),
                OsString::from(ctx.scope.to_string()),
            ];
            if let Some(cookie_file) = &ctx.cookie_file {
                args.push(OsString::from("--cookie-file"));
                args.push(cookie_file.as_os_str().to_owned());
            }
            if let Some(proxy) = &ctx.proxy {
                args.push(OsString::from("--proxy"));
                args.push(OsString::from(proxy));
            }
            ("athletic-api", "AthleticApiLane", args)
        }
    }
}

async fn execute_run(
    ctx: &RunContext,
    max_pages: Option<usize>,
    processes: &mut ManagedProcesses,
) -> Result<(&'static str, usize, usize, Option<String>)> {
    let [fabric, admin_port, ingress_port, worker_port] = ctx.ports;
    let control_http = build_http_client(Duration::from_secs(10))?;
    let collect_http = build_http_client(Duration::from_mins(16))?;
    let admin_url = format!("http://127.0.0.1:{admin_port}");
    let ingress_url = format!("http://127.0.0.1:{ingress_port}");
    let worker_url = format!("http://127.0.0.1:{worker_port}");
    let restate_proc = processes
        .restate
        .as_mut()
        .context("Restate process missing")?;
    restate_proc
        .wait_port(fabric, Duration::from_secs(30), &ctx.restate_log)
        .await?;
    wait_restate_ready(
        &control_http,
        &admin_url,
        &ingress_url,
        restate_proc,
        &ctx.restate_log,
    )
    .await?;
    let (worker_label, service_name, worker_args) = build_worker_args(ctx, worker_port);
    let mut worker = OwnedProcess::spawn(
        worker_label,
        &ctx.worker_bin,
        &worker_args,
        &ctx.run_dir,
        &ctx.worker_log,
        false,
    )?;
    worker
        .wait_port(worker_port, Duration::from_secs(90), &ctx.worker_log)
        .await?;
    processes.worker = Some(worker);
    let deployment = register_deployment(&admin_url, &worker_url).await?;
    eprintln!(
        "Registered worker {} (deployment {}) | service={} rps={} in_flight={} batch_size={}",
        worker_url,
        deployment
            .get("id")
            .and_then(Value::as_str)
            .map_or("unknown", |id| id),
        service_name,
        ctx.limits.rps,
        ctx.limits.in_flight,
        ctx.limits.batch_size
    );
    run_batches(
        &collect_http,
        &ingress_url,
        service_name,
        &ctx.run_id,
        ctx.limits,
        max_pages,
    )
    .await
}

async fn orchestrate(args: RunArgs) -> Result<()> {
    let ctx = prepare_run(&args).await?;
    let restate = OwnedProcess::spawn(
        "restate-server",
        &ctx.restate_bin,
        &[
            OsString::from("--config-file"),
            ctx.toml_path.as_os_str().to_owned(),
            OsString::from("--no-logo"),
        ],
        &ctx.run_dir,
        &ctx.restate_log,
        true,
    )?;
    let mut processes = ManagedProcesses {
        worker: None,
        restate: Some(restate),
    };
    let execution = execute_run(&ctx, args.max_pages, &mut processes).await;
    let shutdown = processes.shutdown().await;
    let (outcome, total_saved, batches, stop_reason) = execution?;
    let mut db = connect().await?;
    let post_db = db_status(&mut db).await?;
    db.close().await?;
    println!(
        "{}",
        serde_json::to_string_pretty(&json!({
            "run_id": ctx.run_id,
            "outcome": outcome,
            "total_saved": total_saved,
            "batches": batches,
            "stop_reason": stop_reason,
            "run_dir": ctx.run_dir,
            "shutdown": shutdown,
            "database": post_db,
        }))?
    );
    Ok(())
}
