use super::{capture, connect, queue};
use anyhow::{Context, Result, ensure};
use scraper::{ElementRef, Html, Selector};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::Connection;
use std::{path::Path, time::Duration};
use url::Url;

fn select(s: &str) -> Result<Selector> {
    Selector::parse(s).map_err(|_| anyhow::anyhow!("Invalid result selector"))
}
fn text(el: ElementRef<'_>) -> String {
    el.text()
        .flat_map(str::split_whitespace)
        .collect::<Vec<_>>()
        .join(" ")
}
fn path(el: ElementRef<'_>) -> Option<&str> {
    el.value()
        .attr("href")?
        .strip_prefix("https://www.athletic.net")
        .or_else(|| el.value().attr("href").filter(|v| v.starts_with('/')))
}
fn parse(raw: &str, body: &str) -> Result<(Value, Vec<String>)> {
    let lower = body.to_ascii_lowercase();
    ensure!(
        ![
            "captcha",
            "just a moment",
            "please wait and try again",
            "too many requests",
            "rate limit",
            "access denied",
            "sign in to continue",
            "blurred-row",
            "type=\"password\""
        ]
        .iter()
        .any(|s| lower.contains(s)),
        "Access or login required"
    );
    let doc = Html::parse_document(body);
    let headings = doc
        .select(&select("h1,h2,h3")?)
        .map(text)
        .collect::<Vec<_>>();
    let athlete = select("a[href*='/athlete/']")?;
    let team = select("a[href*='/team/']")?;
    let grade = select("td.grade")?;
    let result = select("a[href*='/result/']")?;
    let mut marks = Vec::new();
    let mut skipped = 0_usize;
    let rows = doc
        .select(&select("table tr")?)
        .filter_map(|tr| {
            let a = tr.select(&athlete).next()?;
            let school = tr.select(&team).find(|t| !text(*t).is_empty());
            let Some((t, g)) = school.zip(tr.select(&grade).next()) else {
                skipped = skipped.saturating_add(1);
                return None;
            };
            let id = path(a)?.split('/').nth(2)?;
            if let Some(m) = tr.select(&result).next() {
                marks.push(json!([id, text(m), path(m)?, text(g)]));
            }
            Some(json!([text(a), path(a)?, text(t), path(t)?, text(g)]))
        })
        .collect::<Vec<_>>();
    let page = doc
        .select(&select("a[aria-current='page']")?)
        .next()
        .context("Missing ranking pagination")?;
    let n = text(page).parse::<u64>()?;
    let next = doc
        .select(&select("a.page-link")?)
        .any(|e| text(e).parse::<u64>().ok() == n.checked_add(1));
    let (mut receipt, links) = capture::parse(
        raw,
        "",
        &json!({"rows":rows,"headings":headings,"page":n,"next":next}),
    )?;
    let object = receipt.as_object_mut().context("Ranking receipt")?;
    object.insert("marks".into(), json!(marks));
    object.insert("rows_skipped".into(), json!(skipped));
    Ok((receipt, links))
}
async fn request(raw: &str) -> Result<(Value, Vec<String>)> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .no_proxy()
        .timeout(Duration::from_secs(45))
        .user_agent("TrackerV2/0.1 public ranking reader")
        .build()?;
    let mut response = client.get(raw).send().await?;
    let status = response.status();
    let retry = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok());
    ensure!(
        status.as_u16() == 200 && retry.is_none(),
        "HTTP {status}, Retry-After {retry:?}. Held for review"
    );
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        ensure!(
            bytes.len().saturating_add(chunk.len()) <= 8_388_608,
            "Ranking exceeds size cap"
        );
        bytes.extend_from_slice(&chunk);
    }
    parse(raw, std::str::from_utf8(&bytes)?)
}
pub(in crate::native_ops::slate) async fn step(dir: &Path) -> Result<Value> {
    let mut db = connect().await?;
    let next:Option<String>=sqlx::query_scalar("SELECT url FROM slate_athletic.browser_pages WHERE status='pending' AND attempts=0 ORDER BY priority,url LIMIT 1").fetch_optional(&mut db).await?;
    let raw = next.context("No pending public page")?;
    ensure!(
        queue::route(&raw) && Url::parse(&raw)?.path().contains("/rankings/list/"),
        "Only published ranking URLs supported"
    );
    let (url, state) = queue::next(&mut db).await?.context("No job")?;
    ensure!(raw == url, "Queue changed before dispatch");
    tokio::time::sleep(capture::PAGE).await;
    let result = match request(&url).await {
        Ok((receipt, links)) => {
            let dest = dir.join(format!(
                "track-batch-public-{:x}.ndjson",
                Sha256::digest(url.as_bytes())
            ));
            let tmp = tempfile::NamedTempFile::new_in(dir)?;
            std::fs::write(tmp.path(), serde_json::to_vec(&receipt)?)?;
            tmp.as_file().sync_all()?;
            tmp.persist_noclobber(dest)?;
            queue::finish(&mut db, &url, 1, Some(&receipt), &links, &state).await?;
            json!({"phase":"saved","url":url,"requests":1,"rows":receipt.get("rows").and_then(Value::as_array).map(Vec::len)})
        }
        Err(e) => {
            queue::finish(&mut db, &url, 1, None, &[], &state).await?;
            sqlx::query("UPDATE slate_athletic.browser_pages SET reason=$2 WHERE url=$1 AND status='blocked'").bind(&url).bind(e.to_string()).execute(&mut db).await?;
            json!({"phase":"stopped","url":url,"requests":1,"reason":e.to_string()})
        }
    };
    db.close().await?;
    Ok(result)
}

#[cfg(test)]
mod tests {
    const URL: &str =
        "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=79";
    #[test]
    fn given_challenge_or_empty_shell_when_checked_then_never_save() {
        for body in [
            "<h1>Please Wait And Try Again</h1>",
            "captcha",
            "<app-root></app-root>",
        ] {
            assert!(super::parse(URL, body).is_err());
        }
    }
    #[test]
    fn given_public_html_when_grade_and_page_match_then_keep_mark_and_checkpoint()
    -> anyhow::Result<()> {
        let html = r#"<h3>2026 High School Track &amp; Field Performance List | 100 Meters</h3><a aria-current="page">79</a><a class="page-link">80</a><table><tr><td><a href="/athlete/123/track-and-field">Ada Test</a><a href="/team/10/track">East</a><a href="/result/abc">13.50</a></td><td class="grade">10</td></tr></table>"#;
        let (receipt, next) = super::parse(URL, html)?;
        assert_eq!(receipt["marks"][0][1], "13.50");
        assert_eq!(next, [URL.replace("79", "80")]);
        assert!(super::parse(URL, &html.replace(">79<", ">78<")).is_err());
        Ok(())
    }
}
