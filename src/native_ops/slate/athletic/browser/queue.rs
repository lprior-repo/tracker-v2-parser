use super::super::state_code;
use crate::model::Sport;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{BufRead, BufReader},
    path::Path,
};
use url::Url;

const SETUP: &str = r"
CREATE SCHEMA IF NOT EXISTS slate_athletic;
CREATE TABLE IF NOT EXISTS slate_athletic.browser_pages(
    url text PRIMARY KEY, state text, priority int NOT NULL,
    status text NOT NULL DEFAULT 'pending', started timestamptz, finished timestamptz, attempts int NOT NULL DEFAULT 0,
    receipt jsonb, requests int, reason text
);
CREATE TABLE IF NOT EXISTS slate_athletic.browser_control(
    id integer PRIMARY KEY CHECK (id=1), phase text NOT NULL, updated timestamptz NOT NULL DEFAULT now()
);
INSERT INTO slate_athletic.browser_control(id,phase) VALUES(1,'awaiting_manual_sign_in') ON CONFLICT DO NOTHING;
CREATE INDEX IF NOT EXISTS athletic_browser_pending ON slate_athletic.browser_pages(priority,url) WHERE status='pending'";

pub(super) fn route(raw: &str) -> bool {
    let Ok(url) = Url::parse(raw) else {
        return false;
    };
    if !raw.starts_with("https://www.athletic.net/")
        || url.as_str() != raw
        || url.fragment().is_some()
        || url.host_str() != Some("www.athletic.net")
    {
        return false;
    }
    let parts = url.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let positive = |v: &str| v.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == v);
    match parts.as_slice() {
        [
            "team",
            tid,
            "track-and-field-outdoor" | "track-and-field-indoor" | "cross-country",
            year,
            rest @ ..,
        ] => {
            positive(tid)
                && year
                    .parse::<u16>()
                    .is_ok_and(|y| (1900..=2100).contains(&y))
                && matches!(rest, [] | ["athlete-records"])
                && url.query().is_none()
        }
        [
            "TrackAndField" | "CrossCountry",
            "rankings",
            "list",
            id,
            "m" | "f",
            event,
        ] => {
            let mut keys = BTreeSet::new();
            positive(id)
                && !event.is_empty()
                && event.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && url.query_pairs().all(|(k, v)| {
                    keys.insert(k.to_string())
                        && match k.as_ref() {
                            "grades" => matches!(v.as_ref(), "9" | "10" | "11" | "12"),
                            "page" => positive(&v),
                            "eventType" => {
                                !v.is_empty()
                                    && v.len() <= 30
                                    && v.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                            }
                            _ => false,
                        }
                })
                && keys.contains("grades")
        }
        _ => false,
    }
}
type Pending = BTreeMap<String, (i32, String)>;
fn seeds(dir: &Path, seasons: &[i32]) -> Result<Pending> {
    let mut todo = Pending::new();
    let mut skip = BTreeSet::new();
    let mut teams = BTreeMap::<String, BTreeSet<String>>::new();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        let Some(name) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        if !name.ends_with(".ndjson")
            || !(name.starts_with("track-")
                || name.ends_with("-directory.ndjson")
                || name == "slate-browser-rankings.ndjson")
        {
            continue;
        }
        for line in BufReader::new(File::open(path)?).lines() {
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let v: Value = serde_json::from_str(&line)?;
            if let Some(st) = v.get("state").and_then(Value::as_str).and_then(state_code)
                && let Some(rows) = v.get("teams").and_then(Value::as_array)
            {
                for team in rows {
                    if let Some(id) = team.get(0).and_then(Value::as_str) {
                        teams.entry(id.to_owned()).or_default().insert(st.into());
                    }
                }
            }
            if let Some(raw) = v.pointer("/firstRoster/url").and_then(Value::as_str) {
                skip.insert(raw.to_owned());
            }
            let Some(raw) = v.get("url").and_then(Value::as_str) else {
                continue;
            };
            skip.insert(raw.to_owned());
            if route(raw)
                && raw.contains("/rankings/list/")
                && let Some(n) = v
                    .get("next_page")
                    .or_else(|| v.get("next"))
                    .and_then(Value::as_u64)
            {
                let mut url = Url::parse(raw)?;
                let prev = url
                    .query_pairs()
                    .find(|(k, _)| k == "page")
                    .and_then(|(_, v)| v.parse::<u64>().ok())
                    .unwrap_or(1);
                if n != prev.saturating_add(1) {
                    continue;
                }
                let fields = url
                    .query_pairs()
                    .filter(|(k, _)| k != "page")
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect::<Vec<_>>();
                url.query_pairs_mut()
                    .clear()
                    .extend_pairs(fields)
                    .append_pair("page", &n.to_string());
                todo.insert(url.to_string(), (3, String::new()));
            }
        }
    }
    for (id, states) in teams {
        if states.len() != 1 {
            continue;
        }
        let label = states.into_iter().next().context("No state")?;

        for &season in seasons {
            for sport in [Sport::Outdoor, Sport::Indoor, Sport::CrossCountry] {
                let raw =
                    crate::sources::athleticnet::team_target(&id, Some(&label), sport, season)?
                        .browser_origin
                        .context("Missing published team route")?;
                if route(&raw) {
                    todo.insert(raw, (5, label.clone()));
                }
            }
        }
    }
    resume(dir, todo, skip)
}
fn resume(dir: &Path, mut todo: Pending, mut skip: BTreeSet<String>) -> Result<Pending> {
    let gaps: Vec<Value> =
        serde_json::from_reader(File::open(dir.join("observed-source-gaps.json"))?)?;
    for gap in gaps {
        if let Some(raw) = gap.get("url").and_then(Value::as_str) {
            skip.insert(raw.to_owned());
        }
    }
    let checkpoint: Value =
        serde_json::from_reader(File::open(dir.join("slate-browser-resume.json"))?)?;
    for item in checkpoint
        .get("next_unchecked")
        .and_then(Value::as_array)
        .context("Missing resume queue")?
    {
        let raw = item
            .get("url")
            .and_then(Value::as_str)
            .context("Missing page URL")?;
        ensure!(route(raw), "Invalid checkpoint route");
        todo.insert(
            raw.to_owned(),
            (
                i32::from(item.get("previous_attempt").is_none()),
                String::new(),
            ),
        );
    }
    todo.retain(|u, _| !skip.contains(u));
    Ok(todo)
}

pub(super) async fn setup(db: &mut PgConnection, dir: &Path, seasons: Vec<i32>) -> Result<()> {
    let dir = dir.to_owned();
    let jobs = tokio::task::spawn_blocking(move || seeds(&dir, &seasons)).await??;
    let mut tx = db.begin().await?;
    sqlx::raw_sql(SETUP).execute(&mut *tx).await?;
    let rows: Vec<_> = jobs
        .into_iter()
        .map(|(url, (priority, state))| json!({"url":url,"state":state,"priority":priority}))
        .collect();
    for batch in rows.chunks(4000) {
        sqlx::query("INSERT INTO slate_athletic.browser_pages(url,state,priority) SELECT url,state,priority FROM jsonb_to_recordset($1) AS q(url text,state text,priority int) ON CONFLICT DO NOTHING").bind(Value::Array(batch.to_vec())).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn status(db: &mut PgConnection) -> Result<Value> {
    let out:Value=sqlx::query_scalar(r"SELECT jsonb_build_object('phase',(SELECT phase FROM slate_athletic.browser_control WHERE id=1),
    'pending',count(*) FILTER (WHERE status='pending'),'running',count(*) FILTER (WHERE status='running'),
    'saved',count(*) FILTER (WHERE status='saved'),'blocked',count(*) FILTER (WHERE status='blocked'),
    'requests',coalesce(sum(requests),0),'states_and_dc',count(distinct nullif(state,'')),
     'indoor_teams',count(*) FILTER (WHERE url like '%/team/%/track-and-field-indoor/%'),
    'outdoor_teams',count(*) FILTER (WHERE url like '%/team/%/track-and-field-outdoor/%'),
    'xc_teams',count(*) FILTER (WHERE url like '%/team/%/cross-country/%'),
    'rankings',count(*) FILTER (WHERE url like '%/rankings/list/%'),'teams',count(*) FILTER (WHERE url like '%/team/%'),
    'last_start',max(started),'last_finish',max(finished)) FROM slate_athletic.browser_pages").fetch_one(db).await?;
    Ok(out)
}
pub(super) async fn next(db: &mut PgConnection) -> Result<Option<(String, String)>> {
    Ok(reserve(db, 1, &[]).await?.into_iter().next())
}
const CLAIM: &str = r"WITH candidates AS (
 SELECT url,priority FROM slate_athletic.browser_pages
 WHERE status='pending' AND attempts=0
 ORDER BY priority, (url=ANY($2::text[])) DESC, url LIMIT $1 FOR UPDATE
)
UPDATE slate_athletic.browser_pages p SET status='running',started=clock_timestamp(),attempts=attempts+1
FROM candidates c WHERE p.url=c.url AND (
 c.priority=(SELECT min(priority) FROM candidates)
 OR (c.url LIKE '%/rankings/list/%' AND c.priority<100
  AND NOT EXISTS(SELECT FROM candidates earlier WHERE earlier.priority<c.priority AND earlier.url NOT LIKE '%/rankings/list/%'))
)
RETURNING p.url,coalesce(p.state,'')";
pub(super) async fn reserve(
    db: &mut PgConnection,
    slots: usize,
    warm: &[String],
) -> Result<Vec<(String, String)>> {
    ensure!((1..=20).contains(&slots), "Invalid reservation count");
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(
        matches!(phase.as_str(), "awaiting_manual_sign_in" | "ready"),
        "Paused after an access stop or interrupted request. No automatic retry."
    );
    let job = sqlx::query_as(CLAIM)
        .bind(i64::try_from(slots)?)
        .bind(warm)
        .fetch_all(&mut *tx)
        .await?;
    if !job.is_empty() {
        sqlx::query(
            "UPDATE slate_athletic.browser_control SET phase='running',updated=now() WHERE id=1",
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(job)
}
const CONTINUATION: &str = r"WITH active AS (
 SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE
)
UPDATE slate_athletic.browser_pages SET status='running',started=clock_timestamp(),attempts=attempts+1
WHERE url=$1 AND status='pending' AND attempts=0 AND priority=4
AND (SELECT phase FROM active)='running'
AND NOT EXISTS(SELECT FROM slate_athletic.browser_pages WHERE status='pending' AND priority<4 AND attempts=0)
RETURNING url,coalesce(state,'')";
pub(super) async fn continuation(
    db: &mut PgConnection,
    url: &str,
) -> Result<Option<(String, String)>> {
    ensure!(
        route(url) && url.contains("/rankings/list/"),
        "Expected a ranking continuation"
    );
    Ok(sqlx::query_as(CONTINUATION)
        .bind(url)
        .fetch_optional(db)
        .await?)
}
const COMPLETE: &str = "UPDATE slate_athletic.browser_control SET phase=CASE
WHEN phase='stopped' OR $1='stopped' THEN 'stopped'
WHEN EXISTS(SELECT FROM slate_athletic.browser_pages WHERE status='running') THEN 'running'
ELSE $1 END, updated=now() WHERE id=1";
pub(super) async fn finish(
    db: &mut PgConnection,
    url: &str,
    count: i32,
    receipt: Option<&Value>,
    links: &[String],
    state: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE")
        .fetch_one(&mut *tx)
        .await?;
    let (status, phase, reason) =
        if receipt.is_some_and(|v| v.get("kind") == Some(&json!("ranking-gap"))) {
            (
                "review",
                "ready",
                "No individual rows in published result view",
            )
        } else if receipt.is_some() {
            ("saved", "ready", "")
        } else {
            (
                "blocked",
                "stopped",
                "Access, session or rendering failure. Manual review required.",
            )
        };
    let n=sqlx::query("UPDATE slate_athletic.browser_pages SET status=$2,receipt=$3,finished=clock_timestamp(),requests=coalesce(requests,0)+$4,reason=$5 WHERE url=$1 AND status='running'").bind(url).bind(status).bind(receipt).bind(count).bind(reason).execute(&mut *tx).await?;
    ensure!(n.rows_affected() == 1, "Reservation missing");
    if let Some(v) = receipt.filter(|r| r.get("kind") == Some(&json!("ranking"))) {
        let year = v
            .get("season")
            .and_then(Value::as_i64)
            .context("Missing season")?;
        let slug = match v.get("competition").and_then(Value::as_str) {
            Some("indoor") => "track-and-field-indoor",
            Some("outdoor") => "track-and-field-outdoor",
            Some("xc") => "cross-country",
            _ => anyhow::bail!("Unknown discipline"),
        };
        let ids: BTreeSet<_> = v
            .get("rows")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|row| row.get(2).and_then(Value::as_str))
            .filter(|id| {
                id.parse::<u64>()
                    .is_ok_and(|n| n > 0 && n.to_string() == *id)
            })
            .collect();
        let targets = ids
            .iter()
            .map(|id| format!("https://www.athletic.net/team/{id}/{slug}/{year}"))
            .collect::<Vec<_>>();
        if matches!(year, 2025 | 2026) {
            sqlx::query("UPDATE slate_athletic.browser_pages SET priority=101 WHERE url=ANY($1) AND status='pending' AND priority=100 AND attempts=0").bind(&targets).execute(&mut *tx).await?;
        } else if (2004..=2027).contains(&year) {
            sqlx::query("INSERT INTO slate_athletic.browser_pages(url,state,priority) SELECT t.url,p.state,102 FROM unnest($1::text[]) AS t(url) JOIN slate_athletic.browser_pages p ON p.url=left(t.url,-4)||'2026' WHERE p.state<>'' AND p.status IN ('pending','saved') AND NOT EXISTS (SELECT FROM slate_athletic.pages old WHERE old.url=t.url) ON CONFLICT DO NOTHING").bind(&targets).execute(&mut *tx).await?;
        }
    }
    if receipt.is_some() {
        for next in links.iter().filter(|l| route(l)).take(250) {
            let label = if next.contains("/team/") { state } else { "" };
            sqlx::query("INSERT INTO slate_athletic.browser_pages(url,state,priority) SELECT $1,$2,4 WHERE NOT EXISTS (SELECT 1 FROM slate_athletic.pages WHERE url=$1) ON CONFLICT DO NOTHING").bind(next).bind(label).execute(&mut *tx).await?;
        }
    }
    sqlx::query(COMPLETE).bind(phase).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

pub(super) const TRIAL: &str =
    "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=79";
const RESERVE: &str = r"
WITH previous AS (
 SELECT p.* FROM slate_athletic.browser_pages p
 WHERE url=$1 AND status='blocked' AND attempts=1 AND requests=1
 AND reason='Missing ranking pagination' AND receipt IS NULL AND finished IS NOT NULL
 AND NOT EXISTS (SELECT FROM slate_athletic.browser_pages WHERE status IN ('blocked','running') AND url<>$1)
 FOR UPDATE
), archive AS (
 INSERT INTO slate_athletic.browser_trials(url,prior_attempt)
 SELECT url,to_jsonb(previous) FROM previous ON CONFLICT DO NOTHING RETURNING url
)
UPDATE slate_athletic.browser_pages SET status='running',started=clock_timestamp(),finished=NULL,attempts=attempts+1,reason=NULL
WHERE url IN (SELECT url FROM archive) RETURNING url,coalesce(state,'')";
pub(super) async fn trial(db: &mut PgConnection) -> Result<(String, String)> {
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(phase == "stopped", "Trial requires the reviewed stop");
    sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.browser_trials(url text PRIMARY KEY,prior_attempt jsonb NOT NULL,recorded_at timestamptz NOT NULL DEFAULT now())").execute(&mut *tx).await?;
    let job = sqlx::query_as(RESERVE)
        .bind(TRIAL)
        .fetch_optional(&mut *tx)
        .await?
        .context("Not the original page 79 rendering failure. No retry")?;
    sqlx::query(
        "UPDATE slate_athletic.browser_control SET phase='running',updated=now() WHERE id=1",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(job)
}
pub(super) async fn recover_rendered(
    db: &mut PgConnection,
    receipt: &Value,
    links: &[String],
) -> Result<()> {
    ensure!(
        receipt.get("verified_trial") == Some(&json!(true))
            && receipt.get("capture_source") == Some(&json!("open_signed_tab"))
            && receipt.get("url") == Some(&json!(TRIAL)),
        "Expected validated open ranking"
    );
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(phase == "stopped", "Not the reviewed stop");
    sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.browser_trial_reviews(url text PRIMARY KEY,failed_attempt jsonb NOT NULL,observed_at timestamptz NOT NULL DEFAULT now(),reason text NOT NULL)").execute(&mut *tx).await?;
    let archived=sqlx::query(r"INSERT INTO slate_athletic.browser_trial_reviews(url,failed_attempt,reason)
        SELECT url,to_jsonb(p),'Worker stopped after a subresource redirect on release 4. Read existing rendered page without navigation.'
        FROM slate_athletic.browser_pages p WHERE url=$1 AND status='blocked' AND attempts=2 AND requests=5 AND receipt IS NULL
        AND finished=timestamptz '2026-12-18 03:35:51.020945+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_trials t WHERE t.url=$1 AND t.prior_attempt->>'reason'='Missing ranking pagination')
        AND NOT EXISTS (SELECT FROM slate_athletic.browser_pages WHERE status IN ('blocked','running') AND url<>$1)
        FOR UPDATE ON CONFLICT DO NOTHING").bind(TRIAL).execute(&mut *tx).await?;
    ensure!(
        archived.rows_affected() == 1,
        "Not the reviewed redirect. Stop preserved"
    );
    sqlx::query("UPDATE slate_athletic.browser_pages SET status='running' WHERE url=$1")
        .bind(TRIAL)
        .execute(&mut *tx)
        .await?;
    finish(&mut tx, TRIAL, 0, Some(receipt), links, "").await?;
    tx.commit().await?;
    Ok(())
}
pub(super) const XC_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=40";
pub(super) async fn reviewed_script(db: &mut PgConnection) -> Result<(String, String)> {
    verified(db).await?;
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(phase == "stopped", "Not a reviewed stop");
    let job=sqlx::query_as(r"WITH reviewed AS (
    SELECT * FROM slate_athletic.browser_pages WHERE url=$1 AND status='blocked' AND attempts=1 AND requests=4
    AND finished=timestamptz '2026-12-18 03:39:26.68749+00' AND receipt IS NULL
    AND NOT EXISTS(SELECT FROM slate_athletic.browser_pages WHERE status IN ('running','blocked') AND url<>$1)
    FOR UPDATE
    ), archive AS (
    INSERT INTO slate_athletic.browser_trial_reviews(url,failed_attempt,reason)
    SELECT url,to_jsonb(reviewed),'HTTP 307 Script on request 4. Reviewed before browser-local resource handling.' FROM reviewed
    ON CONFLICT DO NOTHING RETURNING url)
    UPDATE slate_athletic.browser_pages SET status='running',started=clock_timestamp(),finished=NULL,attempts=attempts+1,reason=NULL
    WHERE url IN (SELECT url FROM archive) RETURNING url,coalesce(state,'')").bind(XC_REVIEW).fetch_optional(&mut *tx).await?.context("Not the reviewed script redirect. No retry")?;
    sqlx::query(
        "UPDATE slate_athletic.browser_control SET phase='running',updated=now() WHERE id=1",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(job)
}
pub(super) const GRADE_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=26";
pub(super) const SOCKET_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=185";
pub(super) const XHR_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=91";
pub(super) const CLASS_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=260";
pub(super) const BATCH_REVIEW: &str =
    "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=445";
pub(super) const TRACK_REVIEW: &str =
    "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=80";
const RESERVE_XC: &str = r"WITH previous AS (
        SELECT p.* FROM slate_athletic.browser_pages p WHERE url=$1 AND status='blocked' AND ((url='https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=80' AND receipt IS NULL AND ((attempts=1 AND requests=14 AND reason='Unpaced WebSocket handshake'
        AND started=timestamptz '2026-12-18 16:31:56.763314+00' AND finished=timestamptz '2026-12-18 16:32:12.284441+00')
        OR (attempts=2 AND requests=34 AND reason='Resource failed: XHR net::ERR_ABORTED'
        AND started=timestamptz '2026-12-18 16:34:06.720195+00' AND finished=timestamptz '2026-12-18 16:34:28.136095+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_diagnostics WHERE url=$1 AND attempt=1 AND prior_attempt->>'reason'='Unpaced WebSocket handshake')))
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=79' AND status='saved' AND receipt->>'next_page'='80'))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=445' AND attempts=1 AND requests=1 AND receipt IS NULL AND reason='Unpaced WebSocket handshake'
        AND started=timestamptz '2026-12-18 16:21:52.197832+00' AND finished=timestamptz '2026-12-18 16:21:55.995163+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=444' AND status='saved' AND receipt->>'next_page'='445'))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=260' AND attempts=1 AND requests=1 AND receipt IS NULL AND reason='Unpaced WebSocket handshake'
        AND started=timestamptz '2026-12-18 16:04:49.693567+00' AND finished=timestamptz '2026-12-18 16:04:51.901146+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=259' AND status='saved' AND receipt->>'next_page'='260'))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=91' AND attempts=1 AND requests=2 AND receipt IS NULL AND reason='Resource failed: XHR'
        AND started=timestamptz '2026-12-18 15:46:08.463502+00' AND finished=timestamptz '2026-12-18 15:46:14.766483+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=90' AND status='saved' AND receipt->>'next_page'='91'))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=185'
        AND receipt IS NULL AND reason='Unpaced WebSocket handshake'
        AND ((attempts=1 AND requests=34 AND started=timestamptz '2026-12-18 13:52:41.131736+00' AND finished=timestamptz '2026-12-18 13:53:45.957247+00')
        OR (attempts=2 AND requests=57 AND started=timestamptz '2026-12-18 15:25:50.286805+00' AND finished=timestamptz '2026-12-18 15:26:15.293775+00'
        AND EXISTS(SELECT FROM slate_athletic.browser_diagnostics WHERE url=$1 AND attempt=1 AND prior_attempt->>'reason'='Unpaced WebSocket handshake')))
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=184' AND status='saved' AND receipt->>'next_page'='185'))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=26'
        AND attempts=1 AND requests=94 AND started=timestamptz '2026-12-18 04:41:55.198015+00' AND finished=timestamptz '2026-12-18 04:44:38.044963+00'
        AND receipt IS NULL AND reason='Grade evidence missing or inconsistent'
        AND EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url='https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=40' AND status='saved' AND jsonb_array_length(receipt->'marks')=101))
        OR (url='https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=40' AND attempts=11 AND requests=555
        AND started=timestamptz '2026-12-18 04:34:46.754374+00' AND finished=timestamptz '2026-12-18 04:37:25.51641+00' AND receipt IS NULL
        AND reason='Missing ranking heading'
        AND EXISTS(SELECT FROM slate_athletic.browser_diagnostics WHERE url=$1 AND attempt=10)
        AND EXISTS(SELECT FROM slate_athletic.browser_trial_reviews WHERE url=$1 AND failed_attempt->>'attempts'='1')))
        AND NOT EXISTS(SELECT FROM slate_athletic.browser_pages WHERE status IN ('blocked','running') AND url<>$1)
        FOR UPDATE
    ), archive AS (
        INSERT INTO slate_athletic.browser_diagnostics(url,attempt,prior_attempt) SELECT url,attempts,to_jsonb(previous) FROM previous
        ON CONFLICT DO NOTHING RETURNING url
    )
    UPDATE slate_athletic.browser_pages SET status='running',started=clock_timestamp(),finished=NULL,attempts=attempts+1,reason=NULL
    WHERE url IN (SELECT url FROM archive) RETURNING url,coalesce(state,'')";
pub(super) async fn diagnose_xc(db: &mut PgConnection, reviewed: &str) -> Result<(String, String)> {
    verified(db).await?;
    let mut tx = db.begin().await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(phase == "stopped", "Expected the reviewed ranking stop");
    sqlx::query("CREATE TABLE IF NOT EXISTS slate_athletic.browser_diagnostics(url text NOT NULL,attempt int NOT NULL,prior_attempt jsonb NOT NULL,recorded_at timestamptz NOT NULL DEFAULT now(),PRIMARY KEY(url,attempt))").execute(&mut *tx).await?;
    let job = sqlx::query_as(RESERVE_XC)
        .bind(reviewed)
        .fetch_optional(&mut *tx)
        .await?
        .context("No eligible ranking incident. Queue left untouched")?;
    sqlx::query(
        "UPDATE slate_athletic.browser_control SET phase='running',updated=now() WHERE id=1",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(job)
}
pub(super) async fn record_stop(
    db: &mut PgConnection,
    url: &str,
    count: i32,
    state: &str,
    detail: &str,
) -> Result<()> {
    let mut tx = db.begin().await?;
    finish(&mut tx, url, count, None, &[], state).await?;
    sqlx::query(
        "UPDATE slate_athletic.browser_pages SET reason=$2 WHERE url=$1 AND status='blocked'",
    )
    .bind(url)
    .bind(detail)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
pub(super) async fn verified(db: &mut PgConnection) -> Result<()> {
    let saved:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM slate_athletic.browser_pages WHERE url=$1 AND status='saved' AND attempts=2 AND receipt->>'verified_trial'='true')").bind(TRIAL).fetch_one(db).await?;
    ensure!(saved, "Page 79 has not passed signed capture");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_a_free_slot_when_continuing_then_only_claim_once_during_an_active_group()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
        CREATE TEMP TABLE browser_control(id int,phase text) ON COMMIT DROP;
        INSERT INTO pg_temp.browser_control VALUES(1,'stopped');
        INSERT INTO pg_temp.browser_pages(url,priority) VALUES ('page',4),('team',100),('earlier',1);")
            .execute(&mut *tx).await?;
        let sql = CONTINUATION.replace("slate_athletic.", "pg_temp.");
        for (phase, url, expected) in [
            ("stopped", "page", 0),
            ("ready", "page", 0),
            ("running", "team", 0),
            ("running", "page", 0),
            ("running", "page", 1),
            ("running", "page", 0),
        ] {
            sqlx::query("UPDATE pg_temp.browser_control SET phase=$1")
                .bind(phase)
                .execute(&mut *tx)
                .await?;
            let claimed = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(url)
                .fetch_all(&mut *tx)
                .await?;
            assert_eq!(claimed.len(), expected);
            if phase == "running" && url == "page" {
                sqlx::query("UPDATE pg_temp.browser_pages SET status='saved' WHERE url='earlier'")
                    .execute(&mut *tx)
                    .await?;
            }
        }
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_twenty_slots_when_claiming_twice_then_reserve_distinct_pages_and_defer_teams()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
        INSERT INTO pg_temp.browser_pages(url,priority) SELECT '/rankings/list/'||i,5 FROM generate_series(1,25) i;
        INSERT INTO pg_temp.browser_pages(url,priority) VALUES ('/team/1',100);").execute(&mut *tx).await?;
        let claim = CLAIM.replace("slate_athletic.", "pg_temp.");
        let mut pages = BTreeSet::new();
        for size in [20, 5] {
            let rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(claim.as_str()))
                .bind(20_i64)
                .bind(Vec::<String>::new())
                .fetch_all(&mut *tx)
                .await?;
            assert_eq!(rows.len(), size);
            for url in rows {
                assert!(url.contains("/rankings/list/") && pages.insert(url));
            }
        }
        assert_eq!(pages.len(), 25);
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_two_continuations_when_four_slots_open_then_fill_them_with_rankings_before_teams()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
        INSERT INTO pg_temp.browser_pages(url,priority) VALUES ('/rankings/list/2',4),('/rankings/list/1',4),('/rankings/list/3',5),('/rankings/list/4',6),('/team/1',100);")
            .execute(&mut *tx).await?;
        let claim = CLAIM.replace("slate_athletic.", "pg_temp.");
        let mut rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(claim.as_str()))
            .bind(8_i64)
            .bind(Vec::<String>::new())
            .fetch_all(&mut *tx)
            .await?;
        rows.sort();
        assert_eq!(
            rows,
            [
                "/rankings/list/1",
                "/rankings/list/2",
                "/rankings/list/3",
                "/rankings/list/4"
            ]
        );
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pg_temp.browser_pages WHERE url='/team/1' AND status='pending' AND attempts=0").fetch_one(&mut *tx).await?,1);
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_parallel_rankings_when_one_stops_then_a_later_save_cannot_release_the_queue()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
        CREATE TEMP TABLE browser_control(id int,phase text,updated timestamptz) ON COMMIT DROP;
        INSERT INTO pg_temp.browser_control(id,phase) VALUES(1,'running');
        INSERT INTO pg_temp.browser_pages(url,priority) VALUES ('rank-b',4),('rank-a',4),('team',100),('rank-c',4);")
            .execute(&mut *tx).await?;
        let claim = CLAIM.replace("slate_athletic.", "pg_temp.");
        let complete = COMPLETE.replace("slate_athletic.", "pg_temp.");
        let mut rows = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(claim.as_str()))
            .bind(2_i64)
            .bind(vec!["rank-c"])
            .fetch_all(&mut *tx)
            .await?;
        rows.sort();
        assert_eq!(rows, ["rank-a", "rank-c"]);
        let pending = sqlx::query_scalar::<_, String>(sqlx::AssertSqlSafe(claim.as_str()))
            .bind(8_i64)
            .bind(Vec::<String>::new())
            .fetch_all(&mut *tx)
            .await?;
        assert_eq!(pending, ["rank-b"]);
        for (page, status, next, expected) in [
            ("rank-b", "saved", "ready", "running"),
            ("rank-c", "blocked", "stopped", "stopped"),
            ("rank-a", "saved", "ready", "stopped"),
        ] {
            let saved=sqlx::query("UPDATE pg_temp.browser_pages SET status=$1 WHERE url=$2 AND attempts=1 AND status='running'").bind(status).bind(page).execute(&mut *tx).await?;
            assert_eq!(saved.rows_affected(), 1);
            sqlx::query(sqlx::AssertSqlSafe(complete.as_str()))
                .bind(next)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query_scalar::<_, String>("SELECT phase FROM pg_temp.browser_control")
                    .fetch_one(&mut *tx)
                    .await?,
                expected
            );
        }
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM pg_temp.browser_pages WHERE url='team' AND status='pending' AND attempts=0").fetch_one(&mut *tx).await?,1);
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_reviewed_failure_when_reserved_then_archive_once_and_preserve_access_holds()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test db configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
        CREATE TEMP TABLE browser_trials(url text primary key,prior_attempt jsonb) ON COMMIT DROP;").execute(&mut *tx).await?;
        let inserted=sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,finished) VALUES($1,'',0,'blocked',1,1,now())").bind(TRIAL).execute(&mut *tx).await?;
        assert_eq!(inserted.rows_affected(), 1);
        let query = RESERVE.replace("slate_athletic.", "pg_temp.");
        sqlx::query("UPDATE pg_temp.browser_pages SET reason='HTTP 403'")
            .execute(&mut *tx)
            .await?;
        assert_eq!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(TRIAL)
                .fetch_all(&mut *tx)
                .await?
                .len(),
            0
        );
        sqlx::query("UPDATE pg_temp.browser_pages SET reason='Missing ranking pagination'")
            .execute(&mut *tx)
            .await?;
        let (url, _): (String, String) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
            .bind(TRIAL)
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(url, TRIAL);
        assert_eq!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(TRIAL)
                .fetch_all(&mut *tx)
                .await?
                .len(),
            0
        );
        let saved: Value = sqlx::query_scalar("SELECT prior_attempt FROM pg_temp.browser_trials")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(saved["requests"], 1);
        assert_eq!(saved["reason"], "Missing ranking pagination");
        let row: (String, i32) =
            sqlx::query_as("SELECT status,attempts FROM pg_temp.browser_pages")
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(row, ("running".into(), 2));
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_xc_heading_stop_when_reviewed_then_reserve_once_and_reject_other_stops()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Test db configuration"))?;
        let mut db = super::super::connect().await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(LIKE slate_athletic.browser_pages INCLUDING DEFAULTS) ON COMMIT DROP;
            CREATE TEMP TABLE browser_diagnostics(url text,attempt int,prior_attempt jsonb,PRIMARY KEY(url,attempt)) ON COMMIT DROP;
            CREATE TEMP TABLE browser_trial_reviews(url text primary key,failed_attempt jsonb) ON COMMIT DROP;").execute(&mut *tx).await?;
        sqlx::query(
            "INSERT INTO pg_temp.browser_trial_reviews VALUES($1,jsonb_build_object('attempts',1))",
        )
        .bind(XC_REVIEW)
        .execute(&mut *tx)
        .await?;
        sqlx::query("INSERT INTO pg_temp.browser_diagnostics VALUES($1,10,'{}')")
            .bind(XC_REVIEW)
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished) VALUES($1,'',0,'blocked',11,555,'2026-12-18 04:34:46.754374+00','2026-12-18 04:37:25.51641+00')").bind(XC_REVIEW).execute(&mut *tx).await?;
        let query = RESERVE_XC.replace("slate_athletic.", "pg_temp.");
        for reason in [
            "HTTP 403",
            "Retry-After received. Dispatch stopped",
            "Access stopped: captcha-frame",
            "Missing ranking heading",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1")
                .bind(reason)
                .execute(&mut *tx)
                .await?;
            let reserved: Option<(String, String)> =
                sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(XC_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?;
            assert_eq!(reserved.is_some(), reason == "Missing ranking heading");
        }
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(XC_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        let row: (String,i32,String,i32)=sqlx::query_as("SELECT p.status,p.attempts,d.prior_attempt->>'reason',(d.prior_attempt->>'requests')::int FROM pg_temp.browser_pages p JOIN pg_temp.browser_diagnostics d USING(url) WHERE attempt=11").fetch_one(&mut *tx).await?;
        assert_eq!(
            row,
            ("running".into(), 12, "Missing ranking heading".into(), 555)
        );
        sqlx::query("UPDATE pg_temp.browser_pages SET status='saved',receipt=jsonb_build_object('marks',$1::jsonb)").bind(json!(vec![1;101])).execute(&mut *tx).await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',0,'blocked',1,94,'2026-12-18 04:41:55.198015+00','2026-12-18 04:44:38.044963+00','Access stopped by HTTP 403')").bind(GRADE_REVIEW).execute(&mut *tx).await?;
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(GRADE_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("UPDATE pg_temp.browser_pages SET reason='Grade evidence missing or inconsistent' WHERE url=$1").bind(GRADE_REVIEW).execute(&mut *tx).await?;
        let reviewed: (String, String) = sqlx::query_as(sqlx::AssertSqlSafe(query.as_str()))
            .bind(GRADE_REVIEW)
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(reviewed.0, GRADE_REVIEW);
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(GRADE_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("UPDATE pg_temp.browser_pages SET status='saved'")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',4,'blocked',1,34,'2026-12-18 13:52:41.131736+00','2026-12-18 13:53:45.957247+00','Unpaced WebSocket handshake')").bind(SOCKET_REVIEW).execute(&mut *tx).await?;
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(SOCKET_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,receipt) VALUES($1,'',4,'saved',jsonb_build_object('next_page',185))").bind(SOCKET_REVIEW.replace("page=185","page=184")).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 403",
            "Unpaced WebSocket handshake",
            "Unpaced WebSocket handshake",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(SOCKET_REVIEW)
                .execute(&mut *tx)
                .await?;
            let prior: i64 =
                sqlx::query_scalar("SELECT count(*) FROM pg_temp.browser_diagnostics WHERE url=$1")
                    .bind(SOCKET_REVIEW)
                    .fetch_one(&mut *tx)
                    .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(SOCKET_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                prior == 0 && reason == "Unpaced WebSocket handshake"
            );
        }
        let saved: (i32, String) = sqlx::query_as(
            "SELECT attempt,prior_attempt->>'reason' FROM pg_temp.browser_diagnostics WHERE url=$1",
        )
        .bind(SOCKET_REVIEW)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(saved, (1, "Unpaced WebSocket handshake".into()));
        sqlx::query("TRUNCATE pg_temp.browser_pages")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',4,'blocked',1,2,'2026-12-18 15:46:08.463502+00','2026-12-18 15:46:14.766483+00','Resource failed: XHR')").bind(XHR_REVIEW).execute(&mut *tx).await?;
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(XHR_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,receipt) VALUES($1,'',4,'saved',jsonb_build_object('next_page',91))").bind(XHR_REVIEW.replace("page=91","page=90")).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 429",
            "Retry-After received. Dispatch stopped",
            "Resource failed: XHR",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(XHR_REVIEW)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(XHR_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                reason == "Resource failed: XHR"
            );
        }
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(XHR_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("TRUNCATE pg_temp.browser_pages")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',4,'blocked',1,1,'2026-12-18 16:04:49.693567+00','2026-12-18 16:04:51.901146+00','Unpaced WebSocket handshake')").bind(CLASS_REVIEW).execute(&mut *tx).await?;
        let reserve = sqlx::AssertSqlSafe(query.as_str());
        assert!(
            sqlx::query(reserve)
                .bind(CLASS_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,receipt) VALUES($1,'',4,'saved',jsonb_build_object('next_page',260))").bind(CLASS_REVIEW.replace("page=260","page=259")).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 403",
            "Retry-After received. Dispatch stopped",
            "Unpaced WebSocket handshake",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(CLASS_REVIEW)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(CLASS_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                reason == "Unpaced WebSocket handshake"
            );
        }
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(CLASS_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("TRUNCATE pg_temp.browser_pages")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',4,'blocked',1,1,'2026-12-18 16:21:52.197832+00','2026-12-18 16:21:55.995163+00','Unpaced WebSocket handshake')").bind(BATCH_REVIEW).execute(&mut *tx).await?;
        let reserve = sqlx::AssertSqlSafe(query.as_str());
        assert!(
            sqlx::query(reserve)
                .bind(BATCH_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,receipt) VALUES($1,'',4,'saved',jsonb_build_object('next_page',445))").bind(BATCH_REVIEW.replace("page=445","page=444")).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 403",
            "Retry-After received. Dispatch stopped",
            "Unpaced WebSocket handshake",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(BATCH_REVIEW)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(BATCH_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                reason == "Unpaced WebSocket handshake"
            );
        }
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(BATCH_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("TRUNCATE pg_temp.browser_pages")
            .execute(&mut *tx)
            .await?;
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,attempts,requests,started,finished,reason) VALUES($1,'',4,'blocked',1,14,'2026-12-18 16:31:56.763314+00','2026-12-18 16:32:12.284441+00','Unpaced WebSocket handshake')").bind(TRACK_REVIEW).execute(&mut *tx).await?;
        let reserve = sqlx::AssertSqlSafe(query.as_str());
        assert!(
            sqlx::query(reserve)
                .bind(TRACK_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,state,priority,status,receipt) VALUES($1,'',4,'saved',jsonb_build_object('next_page',80))").bind(TRACK_REVIEW.replace("page=80","page=79")).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 403",
            "Retry-After received. Dispatch stopped",
            "Unpaced WebSocket handshake",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(TRACK_REVIEW)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(TRACK_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                reason == "Unpaced WebSocket handshake"
            );
        }
        assert!(
            sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                .bind(TRACK_REVIEW)
                .fetch_optional(&mut *tx)
                .await?
                .is_none()
        );
        sqlx::query("UPDATE pg_temp.browser_pages SET status='blocked',requests=34,started='2026-12-18 16:34:06.720195+00',finished='2026-12-18 16:34:28.136095+00' WHERE url=$1").bind(TRACK_REVIEW).execute(&mut *tx).await?;
        for reason in [
            "Access stopped by HTTP 429",
            "Unpaced WebSocket handshake",
            "Resource failed: XHR net::ERR_ABORTED",
        ] {
            sqlx::query("UPDATE pg_temp.browser_pages SET reason=$1 WHERE url=$2")
                .bind(reason)
                .bind(TRACK_REVIEW)
                .execute(&mut *tx)
                .await?;
            assert_eq!(
                sqlx::query(sqlx::AssertSqlSafe(query.as_str()))
                    .bind(TRACK_REVIEW)
                    .fetch_optional(&mut *tx)
                    .await?
                    .is_some(),
                reason == "Resource failed: XHR net::ERR_ABORTED"
            );
        }
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
}
