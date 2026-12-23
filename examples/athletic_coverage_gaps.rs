use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{
    collections::{BTreeMap, BTreeSet},
    str::FromStr,
};
use url::Url;

fn split(raw: &str) -> Option<(String, u32)> {
    let mut url = Url::parse(raw).ok()?;
    if url.origin().ascii_serialization() != "https://www.athletic.net" {
        return None;
    }
    let mut fields = BTreeMap::new();
    for (k, v) in url.query_pairs() {
        if fields.insert(k.to_string(), v.to_string()).is_some() {
            return None;
        }
    }
    let page = fields.remove("page").map_or(Some(1), |s| s.parse().ok())?;
    let grade = fields.remove("grades")?;
    let group = fields.remove("eventType");
    if !fields.is_empty() || page == 0 || !matches!(grade.as_str(), "9" | "10" | "11" | "12") {
        return None;
    }
    url.query_pairs_mut().clear().append_pair("grades", &grade);
    if let Some(g) = group.filter(|g| g != "0") {
        url.query_pairs_mut().append_pair("eventType", &g);
    }
    Some((url.to_string(), page))
}
#[tokio::main]
async fn main() -> Result<()> {
    dotenvy::from_path(std::env::args_os().nth(1).context("local project env")?)
        .map_err(|_| anyhow::anyhow!("Configuration unavailable"))?;
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Configuration error"))?
        .options([
            ("default_transaction_read_only", "on"),
            ("statement_timeout", "120000"),
        ]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local DB only"
    );
    let mut db = PgConnection::connect_with(&opts).await?;
    let mut tx = db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let all:Vec<(String,String)>=sqlx::query_as("SELECT url,status FROM slate_athletic.browser_pages WHERE url LIKE '%/rankings/list/%' UNION ALL SELECT DISTINCT url,'archive' FROM slate_athletic.pages WHERE kind='Ranking'").fetch_all(&mut *tx).await?;
    let mut series = BTreeMap::<String, BTreeSet<u32>>::new();
    let mut completed = BTreeMap::<String, BTreeSet<u32>>::new();
    let mut invalid = 0u64;
    for (url, status) in all {
        if let Some((root, page)) = split(&url) {
            series.entry(root.clone()).or_default().insert(page);
            if matches!(status.as_str(), "saved" | "archive") {
                completed.entry(root).or_default().insert(page);
            }
        } else {
            invalid = invalid.saturating_add(1);
        }
    }
    let mut missing = Vec::new();
    let mut pending_gaps = 0usize;
    for (root, pages) in &series {
        let max = pages.last().copied().unwrap_or(0);
        ensure!(max < 100_000, "Page number outside audit range");
        for n in 1..=max {
            if !pages.contains(&n) {
                missing.push(json!([root, n]));
            } else if completed
                .get(root)
                .is_some_and(|c| c.last().is_some_and(|v| *v > n) && !c.contains(&n))
            {
                pending_gaps = pending_gaps.saturating_add(1);
            }
        }
    }
    let menu:Vec<(String,String,String,i64)>=sqlx::query_as("SELECT sport,category,status,count(*) FROM slate_athletic.ranking_menu GROUP BY 1,2,3 ORDER BY 1,2,3").fetch_all(&mut *tx).await?;
    let inventory:Vec<Value>=sqlx::query_scalar(r"WITH combined AS (
SELECT DISTINCT ON (url) url,status FROM (
 SELECT url,status FROM slate_athletic.browser_pages WHERE url LIKE '%/rankings/list/%'
 UNION ALL SELECT url,'archive' FROM slate_athletic.pages WHERE kind='Ranking'
) q ORDER BY url, CASE status WHEN 'saved' THEN 0 WHEN 'archive' THEN 1 ELSE 2 END)
SELECT jsonb_build_object('sport',s.discipline,'season',s.season,'gender',s.sex,'grade',s.grade,'graduation',s.graduation,'event_urls',count(distinct split_part(b.url,'?',1)),'saved',count(*) filter(where b.status IN ('saved','archive')),'active',count(*) filter(where b.status='running'),'blocked',count(*) filter(where b.status='blocked'),'pending',count(*) filter(where b.status='pending'),'review',count(*) filter(where b.status='review')) FROM slate_athletic.national_classes s LEFT JOIN (SELECT url,status,split_part(url,'/',7) division,split_part(url,'/',8) sex,substring(url from '[?&]grades=([0-9]+)') grade FROM combined) b ON s.division::text=b.division AND s.grade::text=b.grade AND b.sex=CASE s.sex WHEN 'Girls' THEN 'f' ELSE 'm' END AND s.path=split_part(b.url,'/',4) GROUP BY s.discipline,s.season,s.sex,s.grade,s.graduation ORDER BY 1").fetch_all(&mut *tx).await?;
    let options: Vec<Value> = sqlx::query_scalar(
        r"SELECT to_jsonb(m) FROM
        (SELECT sport,category,label,status,evidence,reason FROM slate_athletic.ranking_menu
         ORDER BY sport,category,label) m",
    )
    .fetch_all(&mut *tx)
    .await?;
    let event_matrix: Vec<Value> = sqlx::query_scalar(r"
    WITH records AS (
      SELECT url,status IN ('saved') AS collected FROM slate_athletic.browser_pages WHERE url LIKE '%/rankings/list/%'
      UNION ALL SELECT url,true FROM slate_athletic.pages WHERE kind='Ranking'
    ), normalized AS (
      SELECT split_part(url,'/',4) AS path,split_part(url,'/',7) AS division,
      split_part(url,'/',8) AS sex,substring(url from '[?&]grades=([0-9]+)') AS grade,
      split_part(split_part(url,'/',9),'?',1) AS event,
      coalesce(substring(url from '[?&]eventType=([0-9]+)'),'0') AS category,
      coalesce(substring(url from '[?&]page=([0-9]+)')::int,1) AS page,bool_or(collected) AS collected
      FROM records GROUP BY 1,2,3,4,5,6,7
    ) SELECT to_jsonb(v) FROM (
      SELECT c.discipline AS sport,c.season,n.event,n.category,
        count(DISTINCT (c.sex,c.grade)) AS filters,
        count(DISTINCT (c.sex,c.grade)) FILTER (WHERE collected) AS started,
        count(*) AS known_pages,count(*) FILTER (WHERE collected) AS saved_pages
      FROM normalized n INNER JOIN slate_athletic.national_classes c
      ON c.path=n.path AND c.division::text=n.division AND c.grade::text=n.grade
      AND n.sex=CASE c.sex WHEN 'Girls' THEN 'f' ELSE 'm' END
      GROUP BY 1,2,3,4 ORDER BY 1,2,3,4) v").fetch_all(&mut *tx).await?;
    tx.commit().await?;
    println!(
        "{}",
        json!({"options":options,"event_matrix":event_matrix,"series":series.len(),"series_with_saved_pages":completed.len(),"invalid":invalid,"missing":missing,"known_gaps":pending_gaps,"menu":menu,"filters":inventory,"as_of":chrono::Utc::now()})
    );
    Ok(())
}
