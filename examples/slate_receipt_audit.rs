use anyhow::{Context, Result, ensure};
use futures::TryStreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
    str::FromStr,
};
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    dotenvy::from_path(args.next().context("project env")?)
        .map_err(|_| anyhow::anyhow!("Configuration unavailable"))?;
    let dir = PathBuf::from(args.next().context("capture root")?);
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Configuration invalid"))?
        .options([("default_transaction_read_only", "on")]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "127.0.0.1" | "localhost" | "::1"),
        "Local DB only"
    );
    let mut db = PgConnection::connect_with(&opts).await?;
    let query =
        "SELECT url,receipt FROM slate_athletic.browser_pages WHERE status='saved' ORDER BY url";
    let mut pages = sqlx::query_as::<_, (String, Value)>(query).fetch(&mut db);
    let mut totals = BTreeMap::<String, [u64; 5]>::new();
    let mut ids = BTreeSet::new();
    let mut count = 0u64;
    while let Some((url, r)) = pages.try_next().await? {
        let file = dir.join(format!(
            "track-batch-signed-{:x}.ndjson",
            Sha256::digest(url.as_bytes())
        ));
        let data: Value = serde_json::from_reader(
            std::fs::File::open(&file).with_context(|| format!("Missing {url}"))?,
        )?;
        ensure!(data == r && r["url"] == url, "Receipt mismatch {url}");
        let sport = r
            .get("competition")
            .and_then(Value::as_str)
            .unwrap_or("other");
        let year = r.get("season").and_then(Value::as_u64).unwrap_or_default();
        let t = totals.entry(format!("{sport} {year}")).or_default();
        let rows = r["rows"].as_array().context("rows")?;
        for row in rows {
            if let Some(id) = row.get(1).and_then(Value::as_str) {
                ids.insert(id.to_owned());
            }
        }
        let size = |k: &str| r.get(k).and_then(Value::as_array).map_or(0, Vec::len);
        for (n, v) in t.iter_mut().zip([
            1,
            rows.len() as u64,
            size("marks") as u64,
            r["rows_skipped"].as_u64().unwrap_or(0),
            size("grade_reviews") as u64,
        ]) {
            *n = n.saturating_add(v);
        }
        count = count.saturating_add(1);
    }
    drop(pages);
    db.close().await?;
    println!(
        "{}",
        json!({"matched_files":count,"distinct_ids":ids.len(),"columns":["pages","rows","marks","skipped","grade_review"],"by_sport_season":totals})
    );
    Ok(())
}
