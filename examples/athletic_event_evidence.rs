use anyhow::{Context, Result, ensure};
use serde_json::Value;
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, BufReader},
    str::FromStr,
};
use url::Url;
#[tokio::main]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    dotenvy::from_path(args.next().context("local environment")?)
        .map_err(|_| anyhow::anyhow!("configuration unavailable"))?;
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("local DB required"))?;
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local DB only"
    );
    let dir = args.next().context("captures")?;
    let mode = args.next().context("check or apply")?;
    ensure!(args.next().is_none() && (mode == "check" || mode == "apply"));
    let mut db = PgConnection::connect_with(&opts).await?;
    let targets:Vec<(String,String)>=sqlx::query_as("SELECT sport,url FROM (SELECT DISTINCT c.discipline sport,p.url FROM slate_athletic.pages p JOIN slate_athletic.national_classes c ON c.path='TrackAndField' AND c.division::text=split_part(p.url,'/',7) AND c.season=p.season WHERE p.kind='Ranking' AND split_part(p.url,'/',4)=c.path) t").fetch_all(&mut db).await?;
    let known: BTreeSet<_> = targets.into_iter().collect();
    let mut routes = BTreeMap::<(String, String), BTreeMap<String, String>>::new();
    for file in std::fs::read_dir(dir)? {
        let f = file?;
        let name = f.file_name();
        let n = name.to_string_lossy();
        if !(n.starts_with("track-batch-ranking-") || n.starts_with("track-batch-signed-"))
            || !n.ends_with(".ndjson")
        {
            continue;
        }
        for line in BufReader::new(std::fs::File::open(f.path())?).lines() {
            let l = line?;
            if !l.contains("TrackAndField/rankings/list/") {
                continue;
            }
            let r: Value = serde_json::from_str(&l)?;
            let sport = match r.get("competition").and_then(Value::as_str) {
                Some("indoor") => "Indoor",
                Some("outdoor") => "Outdoor",
                _ => continue,
            };
            let Some(raw) = r.get("url").and_then(Value::as_str) else {
                continue;
            };
            if !known.contains(&(sport.to_string(), raw.to_string()))
                || !raw.starts_with("https://www.athletic.net/TrackAndField/rankings/list/")
                || r.get("rows")
                    .and_then(Value::as_array)
                    .is_none_or(Vec::is_empty)
            {
                continue;
            }
            let url = Url::parse(raw)?;
            if !url.query_pairs().all(|(k, v)| {
                matches!(k.as_ref(), "grades" | "page") || (k == "eventType" && v == "0")
            }) {
                continue;
            }
            let Some((_, label)) = r
                .get("heading")
                .and_then(Value::as_str)
                .and_then(|h| h.split_once("Track & Field Performance List | "))
            else {
                continue;
            };
            let code = url.path().rsplit('/').next().context("event")?;
            let entry = routes
                .entry((sport.to_string(), label.trim().to_string()))
                .or_default()
                .entry(code.to_string())
                .or_insert_with(|| raw.to_string());
            if raw < entry.as_str() {
                *entry = raw.to_string();
            }
        }
    }
    let mut tx = db.begin().await?;
    for ((sport, label), urls) in routes {
        if urls.len() != 1 {
            continue;
        }
        let Some(url) = urls.values().next() else {
            continue;
        };
        let changed=sqlx::query("UPDATE slate_athletic.ranking_menu SET status='resolved',evidence=$3,reason='Verified from archived national ranking heading',updated=now() WHERE sport=$1 AND category='Standard' AND label=$2 AND evidence IS NULL AND (status='pending' OR (status='review' AND reason='No matching published route'))").bind(&sport).bind(&label).bind(url).execute(&mut *tx).await?.rows_affected();
        if changed == 1 {
            println!("{sport} {label} {url}");
        }
    }
    if mode == "apply" {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    Ok(())
}
