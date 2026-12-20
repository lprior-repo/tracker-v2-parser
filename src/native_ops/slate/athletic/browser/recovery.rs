use super::{connect, queue};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::{collections::BTreeSet, path::Path};

const GROUP: &str = r"SELECT url,status,receipt,coalesce(requests,0),
     to_char(started AT TIME ZONE 'UTC','YYYY-MM-DD HH24:MI:SS.US')
 FROM slate_athletic.browser_pages
 WHERE started >= timestamptz '2026-12-18 21:02:29+00' AND started < timestamptz '2026-12-18 21:03:05+00'
 AND state='' AND priority=4 AND attempts=1 AND slate_athletic.class_eligible(url)
 ORDER BY url FOR UPDATE";
type Page = (String, String, Option<Value>, i32, String);

fn validate(url: &str, r: &Value) -> Result<Vec<String>> {
    ensure!(
        queue::route(url)
            && url.contains("/rankings/list/")
            && r["kind"] == "ranking"
            && r["url"] == url
            && r["capture_source"] == "signed_pagination",
        "Unexpected capture"
    );
    let parsed = url::Url::parse(url)?;
    let grade = parsed
        .query_pairs()
        .find(|(k, _)| k == "grades")
        .context("No grade")?
        .1
        .parse::<u64>()?;
    let page = parsed
        .query_pairs()
        .find(|(k, _)| k == "page")
        .context("No page")?
        .1
        .parse::<u64>()?;
    let rows = r
        .get("rows")
        .and_then(Value::as_array)
        .context("Missing rows")?;
    let marks = r
        .get("marks")
        .and_then(Value::as_array)
        .context("Missing marks")?;
    ensure!(
        !marks.is_empty()
            && marks.len() <= rows.len()
            && rows.iter().all(|row| row[3].as_u64() == Some(grade)
                && row[1]
                    .as_str()
                    .is_some_and(|s| s.parse::<u64>().is_ok_and(|id| id > 0))),
        "Invalid ranking rows"
    );
    let ids = rows
        .iter()
        .filter_map(|row| row[1].as_str())
        .collect::<BTreeSet<_>>();
    ensure!(
        ids.len() == rows.len()
            && marks
                .iter()
                .all(|m| m[0].as_str().is_some_and(|id| ids.contains(id))),
        "Missing or duplicate athlete"
    );
    if r.get("next_page").is_some_and(Value::is_null) {
        return Ok(Vec::new());
    }
    let number = page.checked_add(1).context("Page overflow")?;
    ensure!(
        r["next_page"].as_u64() == Some(number),
        "Unexpected continuation"
    );
    let (base, _) = url.rsplit_once("&page=").context("No page")?;
    Ok(vec![format!("{base}&page={number}")])
}

pub async fn reconcile(captures: &Path, apply: bool) -> Result<Value> {
    let mut db = connect().await?;
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    let counts:(i64,i64,i64)=sqlx::query_as("SELECT count(*) FILTER(WHERE status='saved'),count(*) FILTER(WHERE status='running'),count(*) FILTER(WHERE status='blocked') FROM slate_athletic.browser_pages").fetch_one(&mut *tx).await?;
    ensure!(
        (phase == "running" && counts == (6059, 13, 0))
            || (phase == "ready" && counts == (6072, 0, 0)),
        "Unexpected recovery state {phase} {counts:?}"
    );
    let pages: Vec<Page> = sqlx::query_as(GROUP).fetch_all(&mut *tx).await?;
    ensure!(
        pages.len() == 49,
        "Unexpected recorded page count {}",
        pages.len()
    );
    let cutoff = "2026-12-18T21:03:05Z".parse::<chrono::DateTime<chrono::Utc>>()?;
    let mut receipts = Vec::new();
    for (url, status, saved, requests, start) in pages {
        let file = captures.join(format!(
            "track-batch-signed-{:x}.ndjson",
            Sha256::digest(url.as_bytes())
        ));
        ensure!(
            file.symlink_metadata()?.is_file() && file.metadata()?.len() <= 16_777_216,
            "Invalid file"
        );
        let content = std::fs::read(file)?;
        let r: Value = serde_json::from_slice(&content)?;
        let links = validate(&url, &r)?;
        let observed = r
            .get("observed_at")
            .and_then(Value::as_str)
            .context("No timestamp")?
            .parse::<chrono::DateTime<chrono::Utc>>()?;
        let since =
            chrono::NaiveDateTime::parse_from_str(&start, "%Y-%m-%d %H:%M:%S%.f")?.and_utc();
        ensure!(observed >= since && observed < cutoff, "Stale capture");
        if status == "running" {
            ensure!(
                saved.is_none() && requests == 0,
                "Unexpected partial receipt"
            );
            queue::finish(&mut tx, &url, 0, Some(&r), &links, "").await?;
            sqlx::query("UPDATE slate_athletic.browser_pages SET requests=NULL WHERE url=$1 AND status='saved' AND requests=0").bind(&url).execute(&mut *tx).await?;
        } else {
            ensure!(
                status == "saved" && saved.as_ref() == Some(&r),
                "Saved capture mismatch"
            );
        }
        receipts.push(json!({"phase":"saved","url":url,"rows":r.get("rows").and_then(Value::as_array).map(Vec::len),"marks":r.get("marks").and_then(Value::as_array).map(Vec::len),"sha256":format!("{:x}",Sha256::digest(&content)),"requests":(requests>0).then_some(requests)}));
    }
    let ready:bool=sqlx::query_scalar("SELECT phase='ready' AND (SELECT count(*) FROM slate_athletic.browser_pages WHERE status='saved')=6072 AND NOT EXISTS (SELECT FROM slate_athletic.browser_pages WHERE status IN ('running','blocked')) FROM slate_athletic.browser_control WHERE id=1").fetch_one(&mut *tx).await?;
    ensure!(ready, "Recovery incomplete");
    if apply {
        tx.commit().await?;
    } else {
        tx.rollback().await?;
    }
    db.close().await?;
    Ok(json!({"applied":apply,"recovered":counts.1,"pages":receipts}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_a_capture_when_reconstructing_links_then_reject_wrong_grade_duplicate_or_unrelated_results()
    -> Result<()> {
        let raw =
            "https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=9&page=249";
        let mut r = json!({"kind":"ranking","url":raw,"capture_source":"signed_pagination","rows":[["a","1","2",9]],"marks":[["1","11"]],"next_page":250});
        assert_eq!(validate(raw, &r)?, vec![raw.replace("249", "250")]);
        r["next_page"] = Value::Null;
        assert!(validate(raw, &r)?.is_empty());
        r["rows"] = json!([["a", "1", "2", 10]]);
        assert!(validate(raw, &r).is_err());
        r["rows"] = json!([["a", "1", "2", 9], ["a", "1", "2", 9]]);
        assert!(validate(raw, &r).is_err());
        r["rows"] = json!([["a", "3", "2", 9]]);
        assert!(validate(raw, &r).is_err());
        Ok(())
    }
}
