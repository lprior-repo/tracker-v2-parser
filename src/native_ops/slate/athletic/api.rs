pub mod parse;

use self::parse::{
    ApiScope, HttpDisposition, RankingsUrl, TargetUrl, TeamUrl, build_rankings_receipt,
    build_rankings_request, build_team_not_found_receipt, build_team_receipt, classify_http_status,
    extract_team_results, has_blurred_rows, parse_target_url, scope_select_sql,
};
use anyhow::{Context as _, Result, ensure};
use restate_sdk::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::{
    collections::HashMap,
    net::Ipv4Addr,
    path::{Path, PathBuf},
    str::FromStr,
    sync::Arc,
    time::{Duration, Instant},
};
use tokio::{net::TcpListener, sync::Mutex};

const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:134.0) Gecko/20100101 Firefox/134.0";
const MAX_BODY_BYTES: usize = 16_777_216;
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(clap::Args, Debug)]
pub struct Args {
    #[arg(long)]
    project_env: PathBuf,
    #[arg(long)]
    captures: PathBuf,
    #[arg(long)]
    port: u16,
    #[arg(long, value_parser = clap::value_parser!(u8).range(2..=10))]
    approved_rps: u8,
    #[arg(long, value_parser = clap::value_parser!(u8).range(2..=20))]
    approved_in_flight: u8,
    #[arg(long, default_value = "all")]
    scope: ApiScope,
    #[arg(long)]
    cookie_file: Option<PathBuf>,
    #[arg(long)]
    proxy: Option<String>,
}

struct Pacer {
    interval: Duration,
    next_slot: Mutex<Instant>,
}

impl Pacer {
    fn new(rps: u8) -> Self {
        let millis = 1000_u64.checked_div(u64::from(rps)).unwrap_or(100).max(100);
        Self {
            interval: Duration::from_millis(millis),
            next_slot: Mutex::new(Instant::now()),
        }
    }

    async fn wait_turn(&self) {
        let target = {
            let mut guard = self.next_slot.lock().await;
            let now = Instant::now();
            let scheduled = if *guard > now { *guard } else { now };
            *guard = scheduled.checked_add(self.interval).unwrap_or(scheduled);
            scheduled
        };
        let wait = target.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }
}

struct LaneState {
    client: reqwest::Client,
    pool: sqlx::PgPool,
    captures: PathBuf,
    pacer: Pacer,
    in_flight: usize,
    scope: ApiScope,
    cookie: Option<String>,
    shorts: HashMap<(String, i64), String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "phase", rename_all = "lowercase")]
enum PageOutcome {
    Saved { url: String, reason: String },
    Stopped { reason: String },
}

enum FetchOutcome {
    Saved {
        url: String,
        receipt: Value,
        reason: &'static str,
    },
    CircuitBreak(String),
    Failed(String),
}

struct AthleticApiPage {
    state: Arc<LaneState>,
}

#[restate_sdk::service(
    inactivity_timeout = "5m",
    abort_timeout = "1m",
    idempotency_retention = "30 days",
    invocation_retry_policy(
        initial_interval = "500ms",
        factor = 2.0,
        max_interval = "5s",
        max_attempts = 4,
        on_max_attempts = "kill"
    )
)]
impl AthleticApiPage {
    #[handler]
    async fn fetch(
        &self,
        ctx: Context<'_>,
        Json(url): Json<String>,
    ) -> HandlerResult<Json<PageOutcome>> {
        let state = Arc::clone(&self.state);
        ctx.run(move || {
            let lane = Arc::clone(&state);
            let target = url.clone();
            async move { execute_page(&lane, &target).await.map(Json) }
        })
        .name("fetch-and-persist-page")
        .retry_policy(
            RunRetryPolicy::new()
                .initial_delay(Duration::from_millis(500))
                .exponentiation_factor(2.0)
                .max_delay(Duration::from_secs(5))
                .max_attempts(4),
        )
        .await
        .map_err(HandlerError::from)
    }
}

struct AthleticApiLane {
    state: Arc<LaneState>,
}

#[restate_sdk::service(
    inactivity_timeout = "15m",
    abort_timeout = "2m",
    idempotency_retention = "30 days",
    invocation_retry_policy(max_attempts = 1, on_max_attempts = "pause")
)]
impl AthleticApiLane {
    #[handler]
    async fn collect(
        &self,
        ctx: Context<'_>,
        Json(limit): Json<usize>,
    ) -> HandlerResult<Json<Value>> {
        if !(1..=200).contains(&limit) {
            return Err(TerminalError::new("Batch limit must be between 1 and 200").into());
        }
        let state = Arc::clone(&self.state);
        let Json(urls) = ctx
            .run(move || {
                let lane = Arc::clone(&state);
                async move {
                    select_pending_urls(&lane, limit)
                        .await
                        .map(Json)
                        .map_err(|err| HandlerError::from(anyhow::anyhow!("{err:#}")))
                }
            })
            .name("claim-pending-batch")
            .retry_policy(
                RunRetryPolicy::new()
                    .initial_delay(Duration::from_millis(500))
                    .exponentiation_factor(2.0)
                    .max_delay(Duration::from_secs(5))
                    .max_attempts(4),
            )
            .await?;
        if urls.is_empty() {
            return Ok(Json(json!([{"phase": "empty"}])));
        }
        let exhausted = urls.len() < limit;
        let wave_size = self.state.in_flight.max(1);
        let mut results = Vec::with_capacity(urls.len().saturating_add(1));
        let mut stopped_reason: Option<String> = None;
        for wave in urls.chunks(wave_size) {
            let mut calls = Vec::with_capacity(wave.len());
            for url in wave {
                calls.push(
                    ctx.service_client::<AthleticApiPageClient>()
                        .fetch(Json(url.clone()))
                        .call(),
                );
            }
            for call in calls {
                match call.await {
                    Ok(Json(PageOutcome::Saved { url, reason })) => {
                        results.push(json!({"phase": "saved", "url": url, "reason": reason}));
                    }
                    Ok(Json(PageOutcome::Stopped { reason })) => {
                        if stopped_reason.is_none() {
                            stopped_reason = Some(reason);
                        }
                    }
                    Err(err) => {
                        if stopped_reason.is_none() {
                            stopped_reason = Some(format!("Page invocation failed: {err}"));
                        }
                    }
                }
            }
            if stopped_reason.is_some() {
                break;
            }
        }
        if let Some(reason) = stopped_reason {
            results.push(json!({"phase": "stopped", "reason": reason}));
        } else if exhausted {
            results.push(json!({"phase": "empty"}));
        }
        Ok(Json(Value::Array(results)))
    }
}

async fn select_pending_urls(lane: &LaneState, limit: usize) -> Result<Vec<String>> {
    let limit_i64 = i64::try_from(limit).context("Batch limit exceeds i64")?;
    sqlx::query_scalar(scope_select_sql(lane.scope))
        .bind(limit_i64)
        .fetch_all(&lane.pool)
        .await
        .context("Selecting pending URLs")
}

async fn execute_page(lane: &LaneState, url: &str) -> Result<PageOutcome, HandlerError> {
    match fetch_one(lane, url).await {
        FetchOutcome::Saved {
            url: saved_url,
            receipt,
            reason,
        } => {
            save_outcome(lane, &saved_url, &receipt, reason)
                .await
                .map_err(|err| HandlerError::from(anyhow::anyhow!("{err:#}")))?;
            Ok(PageOutcome::Saved {
                url: saved_url,
                reason: reason.to_owned(),
            })
        }
        FetchOutcome::CircuitBreak(reason) => Ok(PageOutcome::Stopped { reason }),
        FetchOutcome::Failed(reason) => {
            eprintln!("api_lane transient failure {url}: {reason}");
            Err(HandlerError::from(anyhow::anyhow!(
                "Request failure on {url}: {reason}"
            )))
        }
    }
}

async fn load_event_catalog(
    client: &reqwest::Client,
    gender: &str,
) -> Result<HashMap<i64, String>> {
    let url = format!("https://www.athletic.net/api/v1/tfRankings/GetEventsTFRI?gender={gender}");
    let body: Vec<Value> = client
        .get(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .send()
        .await
        .context("GetEventsTFRI request")?
        .error_for_status()
        .context("GetEventsTFRI status")?
        .json()
        .await
        .context("GetEventsTFRI decode")?;
    let mut map = HashMap::new();
    for entry in body {
        if let (Some(id), Some(short)) = (
            entry.get("id").and_then(Value::as_i64),
            entry.get("short").and_then(Value::as_str),
        ) {
            map.insert(id, short.to_owned());
        }
    }
    ensure!(!map.is_empty(), "Empty event catalog");
    Ok(map)
}

async fn load_shorts(
    client: &reqwest::Client,
    scope: ApiScope,
) -> Result<HashMap<(String, i64), String>> {
    if scope == ApiScope::Teams {
        return Ok(HashMap::new());
    }
    let mut combined = HashMap::new();
    for gender in ["f", "m"] {
        for (id, short) in load_event_catalog(client, gender).await? {
            combined.insert((gender.to_owned(), id), short);
        }
    }
    Ok(combined)
}

async fn send_json_request(
    lane: &LaneState,
    request: reqwest::RequestBuilder,
) -> Result<std::result::Result<Value, HttpDisposition>> {
    lane.pacer.wait_turn().await;
    let mut builder = request
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::ACCEPT, "application/json");
    if let Some(cookie) = &lane.cookie {
        builder = builder.header(reqwest::header::COOKIE, cookie);
    }
    let response = builder.send().await.context("HTTP request failed")?;
    let disposition = classify_http_status(response.status().as_u16());
    if disposition != HttpDisposition::Ok {
        return Ok(Err(disposition));
    }
    let bytes = response.bytes().await.context("Reading response body")?;
    ensure!(bytes.len() <= MAX_BODY_BYTES, "Response exceeds 16 MiB cap");
    let value: Value = serde_json::from_slice(&bytes).context("Decoding JSON response")?;
    Ok(Ok(value))
}

async fn fetch_rankings(lane: &LaneState, url: &str, parts: &RankingsUrl) -> FetchOutcome {
    let short = parts.event.parse::<i64>().ok().and_then(|id| {
        lane.shorts
            .get(&(parts.gender.clone(), id))
            .map(String::as_str)
    });
    let (endpoint, body) = build_rankings_request(parts, short);
    let request = lane
        .client
        .post(endpoint)
        .header(reqwest::header::REFERER, url)
        .header(reqwest::header::ORIGIN, "https://www.athletic.net")
        .json(&body);
    match send_json_request(lane, request).await {
        Ok(Ok(payload)) => {
            if lane.cookie.is_some() && has_blurred_rows(&payload) {
                return FetchOutcome::CircuitBreak(
                    "Blurred rankings rows returned despite cookie (session expired)".to_owned(),
                );
            }
            FetchOutcome::Saved {
                url: url.to_owned(),
                receipt: build_rankings_receipt(url, &payload),
                reason: "api_lane",
            }
        }
        Ok(Err(HttpDisposition::CircuitBreak(reason))) => FetchOutcome::CircuitBreak(reason),
        Ok(Err(HttpDisposition::NotFound)) => FetchOutcome::Failed("HTTP 404".to_owned()),
        Ok(Err(HttpDisposition::Failure(reason))) => FetchOutcome::Failed(reason),
        Ok(Err(HttpDisposition::Ok)) => FetchOutcome::Failed("Unexpected status".to_owned()),
        Err(err) => FetchOutcome::Failed(format!("{err:#}")),
    }
}

async fn fetch_team_subresource(
    lane: &LaneState,
    endpoint: &str,
    referer: &str,
    jwt: &str,
    season_id: i64,
) -> std::result::Result<Value, FetchOutcome> {
    let url = format!("https://www.athletic.net{endpoint}?seasonId={season_id}");
    let request = lane
        .client
        .get(url)
        .header(reqwest::header::REFERER, referer)
        .header("anettokens", jwt);
    match send_json_request(lane, request).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(HttpDisposition::CircuitBreak(reason))) => Err(FetchOutcome::CircuitBreak(reason)),
        Ok(Err(HttpDisposition::NotFound)) => Ok(Value::Array(Vec::new())),
        Ok(Err(HttpDisposition::Failure(reason))) => Err(FetchOutcome::Failed(reason)),
        Ok(Err(HttpDisposition::Ok)) => Err(FetchOutcome::Failed("Unexpected status".to_owned())),
        Err(err) => Err(FetchOutcome::Failed(format!("{err:#}"))),
    }
}

async fn fetch_team_results(
    lane: &LaneState,
    parts: &TeamUrl,
    referer: &str,
    jwt: &str,
    season_id: i64,
) -> std::result::Result<(Value, Value), FetchOutcome> {
    let endpoint = if parts.sport_code == "xc" {
        "GetResultsGrid"
    } else {
        "GetFullSeasonTeam"
    };
    let url = format!(
        "https://www.athletic.net/api/v1/TeamHome/{endpoint}?teamId={}&seasonId={season_id}",
        parts.team_id
    );
    let request = lane
        .client
        .get(url)
        .header(reqwest::header::REFERER, referer)
        .header("anettokens", jwt);
    match send_json_request(lane, request).await {
        Ok(Ok(value)) => Ok(extract_team_results(parts.sport_code, &value)),
        Ok(Err(HttpDisposition::CircuitBreak(reason))) => Err(FetchOutcome::CircuitBreak(reason)),
        Ok(Err(HttpDisposition::NotFound)) => {
            Ok((Value::Array(Vec::new()), Value::Array(Vec::new())))
        }
        Ok(Err(HttpDisposition::Failure(reason))) => Err(FetchOutcome::Failed(reason)),
        Ok(Err(HttpDisposition::Ok)) => Err(FetchOutcome::Failed("Unexpected status".to_owned())),
        Err(err) => Err(FetchOutcome::Failed(format!("{err:#}"))),
    }
}

async fn fetch_team(lane: &LaneState, url: &str, parts: &TeamUrl) -> FetchOutcome {
    let core_url = format!(
        "https://www.athletic.net/api/v1/TeamHome/GetTeamCore?teamId={}&sport={}&year={}",
        parts.team_id, parts.sport_code, parts.year
    );
    let core_req = lane
        .client
        .get(core_url)
        .header(reqwest::header::REFERER, url);
    let core = match send_json_request(lane, core_req).await {
        Ok(Ok(value)) => value,
        Ok(Err(HttpDisposition::NotFound)) => {
            return FetchOutcome::Saved {
                url: url.to_owned(),
                receipt: build_team_not_found_receipt(url, parts),
                reason: "api_lane_not_found",
            };
        }
        Ok(Err(HttpDisposition::CircuitBreak(reason))) => {
            return FetchOutcome::CircuitBreak(reason);
        }
        Ok(Err(HttpDisposition::Failure(reason))) => return FetchOutcome::Failed(reason),
        Ok(Err(HttpDisposition::Ok)) => {
            return FetchOutcome::Failed("Unexpected status".to_owned());
        }
        Err(err) => return FetchOutcome::Failed(format!("{err:#}")),
    };
    let Some(jwt) = core.get("jwtTeamHome").and_then(Value::as_str) else {
        return FetchOutcome::Saved {
            url: url.to_owned(),
            receipt: build_team_not_found_receipt(url, parts),
            reason: "api_lane_not_found",
        };
    };
    let season_id = core
        .get("seasonInfo")
        .and_then(|info| info.get("seasonId"))
        .and_then(Value::as_i64)
        .unwrap_or(parts.year);
    let athletes =
        match fetch_team_subresource(lane, "/api/v1/TeamHome/GetAthletes", url, jwt, season_id)
            .await
        {
            Ok(value) => value,
            Err(outcome) => return outcome,
        };
    let calendar =
        match fetch_team_subresource(lane, "/api/v1/TeamHomeCal/GetCalendar", url, jwt, season_id)
            .await
        {
            Ok(value) => value,
            Err(outcome) => return outcome,
        };
    let (season_results, relay_results) =
        match fetch_team_results(lane, parts, url, jwt, season_id).await {
            Ok(pair) => pair,
            Err(outcome) => return outcome,
        };
    FetchOutcome::Saved {
        url: url.to_owned(),
        receipt: build_team_receipt(
            url,
            parts,
            &core,
            &athletes,
            &calendar,
            &season_results,
            &relay_results,
        ),
        reason: "api_lane",
    }
}

fn persist_capture(captures: &Path, url: &str, receipt: &Value) -> Result<()> {
    let encoded = serde_json::to_vec(receipt)?;
    ensure!(
        encoded.len() <= MAX_BODY_BYTES,
        "Receipt exceeds 16 MiB cap"
    );
    let path = captures.join(format!(
        "track-batch-signed-{:x}.ndjson",
        Sha256::digest(url.as_bytes())
    ));
    let tmp = tempfile::NamedTempFile::new_in(captures)?;
    std::fs::write(tmp.path(), &encoded)?;
    tmp.as_file().sync_all()?;
    let _ = tmp.persist(&path)?;
    Ok(())
}

async fn save_outcome(lane: &LaneState, url: &str, receipt: &Value, reason: &str) -> Result<()> {
    persist_capture(&lane.captures, url, receipt)?;
    sqlx::query(
        "UPDATE slate_athletic.browser_pages \
         SET status='saved', receipt=$2, finished=clock_timestamp(), reason=$3 \
         WHERE url=$1",
    )
    .bind(url)
    .bind(receipt)
    .bind(reason)
    .execute(&lane.pool)
    .await
    .context("Updating browser_pages row")?;
    Ok(())
}

async fn fetch_one(lane: &LaneState, url: &str) -> FetchOutcome {
    let target = match parse_target_url(url) {
        Ok(parsed) => parsed,
        Err(err) => return FetchOutcome::CircuitBreak(format!("Invalid URL {url}: {err:#}")),
    };
    match target {
        TargetUrl::Rankings(parts) => fetch_rankings(lane, url, &parts).await,
        TargetUrl::Team(parts) => fetch_team(lane, url, &parts).await,
    }
}

async fn connect_pool() -> Result<sqlx::PgPool> {
    let raw_url = std::env::var("DATABASE_URL").context("DATABASE_URL not set")?;
    let opts = PgConnectOptions::from_str(&raw_url)
        .map_err(|_| anyhow::anyhow!("Invalid DATABASE_URL"))?
        .options([("lock_timeout", "5000"), ("statement_timeout", "60000")]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(15))
        .connect_with(opts)
        .await
        .context("Connecting to local PostgreSQL")
}

fn build_http_client(proxy: Option<&str>) -> Result<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .timeout(REQUEST_TIMEOUT)
        .gzip(true);
    if let Some(proxy_url) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(proxy_url)?);
    }
    builder.build().context("Building HTTP client")
}

pub async fn run(args: Args) -> Result<()> {
    dotenvy::from_path(&args.project_env).map_err(|_| {
        anyhow::anyhow!(
            "Project environment unavailable: {}",
            args.project_env.display()
        )
    })?;
    std::fs::create_dir_all(&args.captures)?;
    let cookie = match &args.cookie_file {
        Some(path) => {
            let trimmed = std::fs::read_to_string(path)
                .with_context(|| format!("Reading cookie file {}", path.display()))?
                .trim()
                .to_owned();
            ensure!(!trimmed.is_empty(), "Cookie file is empty");
            Some(trimmed)
        }
        None => None,
    };
    let client = build_http_client(args.proxy.as_deref())?;
    let shorts = load_shorts(&client, args.scope).await?;
    let pool = connect_pool().await?;
    let state = Arc::new(LaneState {
        client,
        pool,
        captures: args.captures,
        pacer: Pacer::new(args.approved_rps),
        in_flight: usize::from(args.approved_in_flight),
        scope: args.scope,
        cookie,
        shorts,
    });
    let endpoint = Endpoint::builder()
        .bind(AthleticApiLane {
            state: Arc::clone(&state),
        })
        .bind(AthleticApiPage { state })
        .build();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, args.port)).await?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    eprintln!(
        "AthleticApiLane + AthleticApiPage ready on {} (scope={} rps={} in_flight={})",
        listener.local_addr()?,
        args.scope,
        args.approved_rps,
        args.approved_in_flight
    );
    HttpServer::new(endpoint)
        .serve_with_cancel(listener, async move {
            tokio::select! {
                _ = terminate.recv() => {},
                _ = interrupt.recv() => {},
            }
        })
        .await;
    Ok(())
}
