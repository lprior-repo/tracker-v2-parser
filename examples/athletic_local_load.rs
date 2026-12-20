use anyhow::{Context, Result, ensure};
use futures::{StreamExt, TryStreamExt, stream};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{
    net::SocketAddr,
    path::{Path, PathBuf},
    str::FromStr,
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::{Instant, MissedTickBehavior},
};

const COUNT: u32 = 300;
const SLOTS: usize = 8;
const OK: &[u8] = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nOK";

async fn respond(listener: &TcpListener) -> Result<()> {
    let (mut socket, peer) = listener.accept().await?;
    ensure!(peer.ip().is_loopback(), "Nonlocal peer");
    let mut input = [0_u8; 128];
    ensure!(socket.read(&mut input).await? > 0, "Missing request");
    tokio::time::sleep(Duration::from_millis(500)).await;
    socket.write_all(OK).await?;
    Ok(())
}

async fn fetch(addr: SocketAddr, file: PathBuf, expected: String) -> Result<(Instant, Value)> {
    ensure!(addr.ip().is_loopback(), "Local listener only");
    let start = Instant::now();
    let mut socket = TcpStream::connect(addr).await?;
    socket
        .write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")
        .await?;
    let mut body = Vec::new();
    socket.take(256).read_to_end(&mut body).await?;
    ensure!(body == OK, "Unexpected local response");
    let bytes = tokio::fs::read(file).await?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes)) == expected,
        "Capture changed"
    );
    let page: Value = serde_json::from_slice(&bytes)?;
    let rows = page
        .get("rows")
        .and_then(Value::as_array)
        .context("Missing rows")?;
    ensure!(
        !rows.is_empty()
            && page
                .get("marks")
                .and_then(Value::as_array)
                .is_some_and(|v| v.len() == rows.len()),
        "Invalid marks"
    );
    Ok((start, page))
}

fn sample(dir: &Path, line: &str) -> Result<(PathBuf, String)> {
    let (expected, name) = line.split_once("  ./").context("Invalid manifest")?;
    let key = name
        .strip_prefix("track-batch-signed-")
        .and_then(|s| s.strip_suffix(".ndjson"))
        .context("Invalid filename")?;
    ensure!(
        [expected, key]
            .iter()
            .all(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())),
        "Invalid hash"
    );
    Ok((dir.join(name), expected.to_owned()))
}

async fn replay(
    db: &mut PgConnection,
    addr: SocketAddr,
    dir: &Path,
    manifest: &str,
    rate: u32,
) -> Result<Value> {
    let mut ticker = tokio::time::interval(
        Duration::from_secs(1)
            .checked_div(rate)
            .context("Invalid rate")?,
    );
    ticker.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let files = manifest
        .lines()
        .take(usize::try_from(COUNT)?)
        .map(|line| sample(dir, line))
        .collect::<Result<Vec<_>>>()?;
    ensure!(
        files.len() == usize::try_from(COUNT)?,
        "Insufficient fixtures"
    );
    let mut tasks = stream::iter(files)
        .zip(stream::unfold(ticker, |mut timer| async move {
            Some((timer.tick().await, timer))
        }))
        .map(|((path, sum), _)| fetch(addr, path, sum))
        .buffer_unordered(SLOTS)
        .boxed();
    let mut times = Vec::new();
    while let Some((stamp, page)) = tasks.try_next().await? {
        let url = page
            .get("url")
            .and_then(Value::as_str)
            .context("Missing URL")?;
        sqlx::query("INSERT INTO pg_temp.replay_receipts VALUES($1,$2)")
            .bind(url)
            .bind(&page)
            .execute(&mut *db)
            .await?;
        times.push(stamp);
    }
    let end = Instant::now();
    times.sort_unstable();
    let first = *times.first().context("Missing start")?;
    let last = *times.last().context("Missing end")?;
    let seconds = last.duration_since(first).as_secs_f64();
    let (pages, rows): (i64, i64) = sqlx::query_as(
        "SELECT count(*),sum(jsonb_array_length(receipt->'rows')) FROM pg_temp.replay_receipts",
    )
    .fetch_one(&mut *db)
    .await?;
    ensure!(pages == i64::from(COUNT), "Missing receipts");
    Ok(
        json!({"target":rate,"slots":SLOTS,"simulated_latency_ms":500,"pages":pages,"rows":rows,
        "starts_per_second":f64::from(COUNT.saturating_sub(1))/seconds,"completed_per_second":f64::from(COUNT)/end.duration_since(first).as_secs_f64(),
        "elapsed_seconds":end.duration_since(first).as_secs_f64()}),
    )
}

fn inputs() -> Result<(String, PathBuf, String, u32)> {
    let mut args = std::env::args().skip(1);
    let env = args.next().context("Specify local project settings")?;
    let dir = PathBuf::from(args.next().context("Specify captures")?);
    let manifest = args.next().context("Specify SHA256 manifest")?;
    let rate = args.next().context("Specify 5 or 10")?.parse::<u32>()?;
    ensure!(
        matches!(rate, 5 | 10) && args.next().is_none(),
        "Only 5 or 10 local requests per second"
    );
    Ok((env, dir, manifest, rate))
}
async fn run() -> Result<Value> {
    let (env, dir, file, rate) = inputs()?;
    let manifest = tokio::fs::read_to_string(file).await?;
    dotenvy::from_path(env).map_err(|_| anyhow::anyhow!("Missing local settings"))?;
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid connection"))?;
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    let mut db = PgConnection::connect_with(&opts).await?;
    let mut tx = db.begin().await?;
    sqlx::query("CREATE TEMP TABLE replay_receipts(url text PRIMARY KEY,receipt jsonb NOT NULL) ON COMMIT DROP").execute(&mut *tx).await?;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = stream::iter(0..COUNT)
        .map(|_| respond(&listener))
        .buffer_unordered(SLOTS)
        .try_collect::<Vec<_>>();
    let (_, result) = tokio::try_join!(server, replay(&mut tx, addr, &dir, &manifest, rate))?;
    tx.rollback().await?;
    let absent: bool = sqlx::query_scalar("SELECT to_regclass('pg_temp.replay_receipts') IS NULL")
        .fetch_one(&mut db)
        .await?;
    ensure!(absent, "Temporary table remains");
    db.close().await?;
    Ok(result)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let result = tokio::time::timeout(Duration::from_secs(100), run()).await??;
    println!("{result}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_a_manifest_when_loading_then_reject_unrelated_paths() {
        let hash = "f".repeat(64);
        let valid = format!("{hash}  ./track-batch-signed-{hash}.ndjson");
        assert!(sample(Path::new("."), &valid).is_ok());
        assert!(sample(Path::new("."), &valid.replace("./", "./../")).is_err());
        assert!(sample(Path::new("."), &valid.replace("signed", "other")).is_err());
    }
}
