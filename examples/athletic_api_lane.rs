use std::{
    collections::HashMap,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, ensure};
use futures::stream::{FuturesUnordered, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64; rv:134.0) Gecko/20100101 Firefox/134.0";

#[derive(Clone)]
struct Lane {
    client: reqwest::Client,
    captures: std::path::PathBuf,
    permits: Arc<tokio::sync::Semaphore>,
    pool: sqlx::PgPool,
    cookie: Option<String>,
}

struct UrlParts {
    discipline: String,
    division: i64,
    gender: String,
    event: String,
    grades: i64,
}

fn parse_url(url: &str) -> Result<UrlParts> {
    let trimmed = url.trim();
    ensure!(
        trimmed.starts_with("https://www.athletic.net/"),
        "Foreign host"
    );
    let (_, rest) = trimmed
        .split_once("//www.athletic.net/")
        .context("Missing host split")?;
    let (path_only, query) = rest.split_once('?').unwrap_or((rest, ""));
    let mut split = path_only.splitn(2, '/');
    let discipline = split.next().context("Missing discipline")?.to_owned();
    ensure!(
        discipline == "TrackAndField" || discipline == "CrossCountry",
        "Unknown discipline"
    );
    let segments: Vec<&str> = split.next().context("Missing path")?.split('/').collect();
    ensure!(
        segments.first() == Some(&"rankings") && segments.get(1) == Some(&"list"),
        "Not a rankings list"
    );
    let division: i64 = segments
        .get(2)
        .copied()
        .context("Missing division")?
        .parse()
        .context("Division not numeric")?;
    let gender = segments
        .get(3)
        .copied()
        .context("Missing gender")?
        .to_owned();
    ensure!(gender == "f" || gender == "m", "Unknown gender");
    let event = segments
        .get(4)
        .copied()
        .context("Missing event")?
        .to_owned();
    let grades = query
        .split_once("grades=")
        .context("Missing grades")?
        .1
        .split('&')
        .next()
        .context("Missing grades value")?
        .parse()
        .context("Grades not numeric")?;
    Ok(UrlParts {
        discipline,
        division,
        gender,
        event,
        grades,
    })
}

async fn event_short(client: &reqwest::Client, gender: &str) -> Result<HashMap<i64, String>> {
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

async fn rankings_payload(lane: &Lane, parts: &UrlParts, short: Option<&str>) -> Result<Value> {
    let discipline = match parts.discipline.as_str() {
        "TrackAndField" => "tfRankings",
        _ => "xcRankings",
    };
    let event_short = short.map_or_else(|| parts.event.clone(), str::to_owned);
    let body = if parts.discipline == "TrackAndField" {
        json!({
            "reportType": "div",
            "mode": "list",
            "divListId": parts.division,
            "recordSetId": Value::Null,
            "locationId": Value::Null,
            "teamId": Value::Null,
            "listId": Value::Null,
            "meetId": Value::Null,
            "indoor": Value::Null,
            "eventShort": event_short,
            "gender": parts.gender,
            "qParams": {"depth": 100, "grades": [parts.grades]},
            "qualifyingListKey": "",
            "version": 2,
            "debug": "",
        })
    } else {
        let distance = parts.event.parse::<i64>().unwrap_or(0);
        json!({
            "reportType": "div",
            "mode": "list",
            "divListId": parts.division,
            "recordSetId": Value::Null,
            "locationId": Value::Null,
            "teamId": Value::Null,
            "listId": Value::Null,
            "meetId": Value::Null,
            "distance": distance,
            "gender": parts.gender,
            "qParams": {"depth": 100, "grades": [parts.grades]},
            "qualifyingListKey": "",
            "version": 2,
            "debug": "",
        })
    };
    let url = format!("https://www.athletic.net/api/v1/{discipline}/GetRankings");
    let mut req = lane
        .client
        .post(url)
        .header(reqwest::header::USER_AGENT, USER_AGENT)
        .header(reqwest::header::CONTENT_TYPE, "application/json");
    if let Some(cookie) = &lane.cookie {
        req = req.header(reqwest::header::COOKIE, cookie);
    }
    let response = req
        .json(&body)
        .send()
        .await
        .context("GetRankings request")?;
    let status = response.status();
    let text = response.text().await.context("GetRankings body")?;
    ensure!(status.is_success(), "GetRankings status {status}");
    serde_json::from_str::<Value>(&text).context("GetRankings decode")
}

fn receipt_from(payload: &Value, url: &str, parts: &UrlParts) -> Value {
    let rows = payload
        .get("groupedRankings")
        .and_then(Value::as_array)
        .and_then(|g| g.first())
        .and_then(Value::as_array)
        .or_else(|| payload.get("rankings").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default();
    let marks: Vec<Value> = rows
        .iter()
        .filter_map(|row| row.get("display").or_else(|| row.get("SortInt")).cloned())
        .collect();
    let season = rows
        .first()
        .and_then(|row| row.get("SeasonID").and_then(Value::as_i64));
    json!({
        "capture_source": "api_lane",
        "competition": parts.division,
        "grade_reviews": [],
        "heading": parts.event,
        "kind": parts.discipline.to_lowercase(),
        "marks": marks,
        "next_page": Value::Null,
        "observed_at": chrono::Utc::now().to_rfc3339(),
        "rows": rows,
        "rows_skipped": 0,
        "season": season,
        "url": url,
    })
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
    tmp.persist(path)?;
    Ok(())
}

async fn fetch_one(
    lane: Lane,
    url: String,
    shorts: Arc<HashMap<String, HashMap<i64, String>>>,
) -> Result<(String, usize, String)> {
    let _permit = lane.permits.acquire().await.context("Permit")?;
    let parts = parse_url(&url)?;
    let short = if parts.discipline == "TrackAndField" {
        let map = shorts.get(&parts.gender).context("Missing event catalog")?;
        parts
            .event
            .parse::<i64>()
            .ok()
            .and_then(|id| map.get(&id).cloned())
            .or_else(|| Some(parts.event.clone()))
    } else {
        Some(parts.event.clone())
    };
    let payload = rankings_payload(&lane, &parts, short.as_deref()).await?;
    let receipt = receipt_from(&payload, &url, &parts);
    let rows = receipt
        .get("rows")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    persist(&lane.captures, &url, &receipt)?;
    sqlx::query("UPDATE slate_athletic.browser_pages SET status='saved', receipt=$2, finished=clock_timestamp(), requests=1, reason='api_lane' WHERE url=$1 AND status='pending'")
        .bind(&url)
        .bind(&receipt)
        .execute(&lane.pool)
        .await
        .context("browser_pages save")?;
    Ok((url, rows, "saved".to_owned()))
}

struct CliArgs {
    captures: std::path::PathBuf,
    limit: usize,
    rps: u64,
    in_flight: usize,
    cookie: Option<String>,
    proxy: Option<String>,
}

fn parse_args() -> Result<CliArgs> {
    let args: Vec<String> = std::env::args().collect();
    let captures = args
        .iter()
        .position(|a| a == "--captures")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .map(std::path::PathBuf::from)
        .context("Missing --captures")?;
    let limit: usize = args
        .iter()
        .position(|a| a == "--limit")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .and_then(|v| v.parse().ok())
        .unwrap_or(500);
    let rps: u64 = args
        .iter()
        .position(|a| a == "--rps")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .and_then(|v| v.parse().ok())
        .unwrap_or(8);
    let in_flight: usize = args
        .iter()
        .position(|a| a == "--in-flight")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .and_then(|v| v.parse().ok())
        .unwrap_or(6);
    let cookie = args
        .iter()
        .position(|a| a == "--cookie-file")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .map(|p| std::fs::read_to_string(p).map(|s| s.trim().to_owned()))
        .transpose()
        .context("Cookie file read")?;
    let proxy = args
        .iter()
        .position(|a| a == "--proxy")
        .and_then(|i| args.get(i.wrapping_add(1)))
        .cloned();
    ensure!((2..=10).contains(&rps), "rps outside validated band");
    ensure!(
        (2..=8).contains(&in_flight),
        "in-flight outside validated band"
    );
    Ok(CliArgs {
        captures,
        limit,
        rps,
        in_flight,
        cookie,
        proxy,
    })
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = parse_args()?;
    let database_url = std::env::var("DATABASE_URL").context("DATABASE_URL missing")?;
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(8)
        .acquire_timeout(Duration::from_secs(20))
        .connect(&database_url)
        .await
        .context("Pool connect")?;

    let limit_i64 = i64::try_from(cli.limit).context("Limit exceeds i64")?;
    let urls: Vec<String> = sqlx::query_scalar("SELECT url FROM slate_athletic.browser_pages WHERE status='pending' AND url LIKE '%rankings/list%' ORDER BY priority, url LIMIT $1")
        .bind(limit_i64)
        .fetch_all(&pool)
        .await
        .context("Pending rankings fetch")?;
    ensure!(!urls.is_empty(), "No pending rankings pages");

    let mut client_builder = reqwest::Client::builder().timeout(Duration::from_secs(30));
    if let Some(proxy_url) = cli.proxy {
        client_builder =
            client_builder.proxy(reqwest::Proxy::all(&proxy_url).context("Proxy build")?);
    }
    let client = client_builder.build().context("Client build")?;
    let mut shorts: HashMap<String, HashMap<i64, String>> = HashMap::new();
    for gender in ["f", "m"] {
        shorts.insert(gender.to_owned(), event_short(&client, gender).await?);
    }
    let shorts = Arc::new(shorts);

    let lane = Lane {
        client: client.clone(),
        captures: cli.captures,
        permits: Arc::new(tokio::sync::Semaphore::new(cli.in_flight)),
        pool: pool.clone(),
        cookie: cli.cookie,
    };

    let gap = Duration::from_millis(1000_u64.checked_div(cli.rps).unwrap_or(1000));
    let mut tasks: FuturesUnordered<_> = urls
        .into_iter()
        .enumerate()
        .map(|(index, url)| {
            let lane = lane.clone();
            let shorts = Arc::clone(&shorts);
            let delay = gap.saturating_mul(u32::try_from(index).unwrap_or(0));
            tokio::spawn(async move {
                tokio::time::sleep(delay).await;
                fetch_one(lane, url, shorts).await
            })
        })
        .collect();

    let mut saved = 0_usize;
    let mut failed = 0_usize;
    let mut rows_total = 0_usize;
    let start = Instant::now();
    while let Some(joined) = tasks.next().await {
        match joined {
            Ok(Ok((url, rows, _))) => {
                saved = saved.saturating_add(1);
                rows_total = rows_total.saturating_add(rows);
                println!("saved {url} rows={rows}");
            }
            Ok(Err(err)) => {
                failed = failed.saturating_add(1);
                println!("failed {err:#}");
            }
            Err(err) => {
                failed = failed.saturating_add(1);
                println!("join {err}");
            }
        }
    }
    let elapsed = start.elapsed().as_secs_f64();
    let saved_f64 = f64::from(u32::try_from(saved).unwrap_or(u32::MAX));
    println!(
        "summary saved={saved} failed={failed} rows={rows_total} elapsed_s={elapsed:.1} rps_effective={:.2}",
        saved_f64 / elapsed.max(0.001)
    );
    pool.close().await;
    Ok(())
}
