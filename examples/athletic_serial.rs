use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{path::PathBuf, str::FromStr, time::Duration};
#[tokio::main]
async fn main() -> Result<()> {
    let mut a = std::env::args_os().skip(1);
    dotenvy::from_path(a.next().context("project env")?)
        .map_err(|_| anyhow::anyhow!("Configuration unavailable"))?;
    let dir = PathBuf::from(a.next().context("captures")?);
    let proof = PathBuf::from(a.next().context("initial receipt")?);
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid configuration"))?
        .options([("default_transaction_read_only", "on")]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local only"
    );
    let mut db = PgConnection::connect_with(&opts).await?;
    ensure!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(817758784,26801)")
            .fetch_one(&mut db)
            .await?,
        "Another serial dispatcher"
    );
    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_mins(12))
        .build()?;
    let mut batch: Value = serde_json::from_reader(std::fs::File::open(proof)?)?;
    let mut pages = 0_u64;
    let mut rows = 0_u64;
    let mut requests = 0_u64;
    let start = std::time::Instant::now();
    for i in 1_u64.. {
        let entries = batch.as_array().context("Expected receipt")?;
        ensure!(entries.len() == 1, "Expected one page");
        let item = entries.first().context("Page")?;
        println!("{} | {item}", chrono::Utc::now());
        if item.get("phase").and_then(Value::as_str) == Some("empty") {
            return Ok(());
        }
        ensure!(
            item.get("phase").and_then(Value::as_str) == Some("saved"),
            "Acquisition stopped, manual review required"
        );
        if item.get("kind").and_then(Value::as_str) != Some("directory") {
            let url = item
                .get("url")
                .and_then(Value::as_str)
                .context("No source")?;
            let file = dir.join(format!(
                "track-batch-signed-{:x}.ndjson",
                Sha256::digest(url.as_bytes())
            ));
            let capture: Value = serde_json::from_reader(std::fs::File::open(file)?)?;
            let (status, receipt): (String, Value) = sqlx::query_as(
                "SELECT status,receipt FROM slate_athletic.browser_pages WHERE url=$1",
            )
            .bind(url)
            .fetch_one(&mut db)
            .await?;
            ensure!(
                capture == receipt
                    && receipt.get("url").and_then(Value::as_str) == Some(url)
                    && matches!(status.as_str(), "saved" | "review"),
                "Capture mismatch"
            );
            if status == "saved" {
                pages = pages.saturating_add(1);
                rows = rows.saturating_add(
                    item.get("rows")
                        .and_then(Value::as_u64)
                        .map_or(0, |count| count),
                );
            }
            requests = requests.saturating_add(
                item.get("requests")
                    .and_then(Value::as_u64)
                    .context("Request count")?,
            );
            println!(
                "{}",
                json!({"verified":pages,"rows":rows,"requests":requests,"elapsed":start.elapsed().as_secs(),"last":url,"status":status,"next_page":receipt.get("next_page")})
            );
        }
        if std::path::Path::new("pause").exists() {
            return Ok(());
        }
        let ready:bool=sqlx::query_scalar("SELECT phase='ready' AND NOT EXISTS(SELECT FROM slate_athletic.browser_pages WHERE status IN ('running','blocked')) FROM slate_athletic.browser_control WHERE id=1").fetch_one(&mut db).await?;
        ensure!(ready, "Paused or interrupted");
        let key = format!("serial-{}-{i}", chrono::Utc::now().timestamp_micros());
        println!("Submitting {key}");
        batch = client
            .post("http://127.0.0.1:28097/AthleticSignedBrowser/collect")
            .header("idempotency-key", key)
            .json(&1)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
    }
    Ok(())
}
