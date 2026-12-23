use anyhow::{Context, Result, ensure};
use chrono::{DateTime, NaiveDateTime, Utc};
use serde_json::{Value, json};
use sqlx::{
    Connection,
    postgres::{PgConnectOptions, PgConnection},
};
use std::{
    fs::File,
    io::{BufRead, BufReader},
    str::FromStr,
};

#[derive(Default)]
struct DataTiming {
    pending: bool,
    released: Option<DateTime<Utc>>,
    samples: std::collections::VecDeque<i64>,
}

impl DataTiming {
    fn observe(&mut self, line: &str) -> Result<()> {
        if line.starts_with("Dispatch ") {
            self.pending = line.starts_with("Dispatch XHR | SameOrigin |");
            self.released = None;
        } else if let Some((time, event)) = line.split_once(" UTC | ") {
            if event.starts_with("released ") {
                self.released =
                    if std::mem::take(&mut self.pending) && event == "released 1 requests | XHR" {
                        Some(NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S%.f")?.and_utc())
                    } else {
                        None
                    };
            } else if event.starts_with("Response ")
                && let Some(start) = self.released.take()
                && event == "Response 200 | XHR"
            {
                let end = NaiveDateTime::parse_from_str(time, "%Y-%m-%d %H:%M:%S%.f")?.and_utc();
                let delta = end.signed_duration_since(start).num_milliseconds();
                if delta >= 0 {
                    if self.samples.len() == 20 {
                        self.samples.pop_front();
                    }
                    self.samples.push_back(delta);
                }
            }
        }
        Ok(())
    }

    fn stats(&self) -> Value {
        let n = self.samples.len();
        let mean = self
            .samples
            .iter()
            .copied()
            .fold(0_i64, i64::saturating_add)
            .checked_div(i64::try_from(n).unwrap_or_default());
        json!({"samples":n,"mean_ms":mean,"min_ms":self.samples.iter().min(),"max_ms":self.samples.iter().max()})
    }
}

fn limits(header: &str) -> Result<(u64, i64)> {
    let (gap, slots) = header
        .split_once(" | slots ")
        .context("Missing slot count")?;
    let gap = gap.parse::<i64>()?;
    let slots = slots.parse::<u64>()?;
    ensure!(
        (2..=20).contains(&slots)
            && (slots <= 8 || gap == 100_000)
            && gap > 0
            && (2_u64..=10).any(|r| 1_000_000_u64.div_ceil(r) == gap.unsigned_abs()),
        "Invalid release budget"
    );
    Ok((slots, gap))
}
fn gap_for(releases: u64, minimum: i64) -> i64 {
    match releases {
        0..=60 => minimum.max(500_000),
        61..=210 => minimum.max(200_000),
        _ => minimum,
    }
}
fn progress(reader: impl BufRead, checks: &Value, now: DateTime<Utc>) -> Result<Value> {
    let start = checks
        .get("last_start")
        .and_then(Value::as_str)
        .map(str::parse::<DateTime<Utc>>)
        .transpose()?;
    let mut previous: Option<DateTime<Utc>> = None;
    let mut shortest: Option<i64> = None;
    let mut count = 0u64;
    let mut current = 0u64;
    let mut short = 0u64;
    let mut last_kind = None;
    let mut timing = DataTiming::default();
    let mut slots = 1_u64;
    let mut gap_floor = 1_000_000;
    let mut violations = 0_u64;
    let mut first = None;
    let mut minute = 0_u32;
    let mut five = 0_u32;
    for line in reader.lines() {
        let line = line?;
        if let Some(n) = line.strip_prefix("Shared request budget | gap_us ") {
            ensure!(count == 0 && slots == 1, "Unexpected budget change");
            (slots, gap_floor) = limits(n)?;
            continue;
        }
        if slots == 1 {
            timing.observe(&line)?;
        }
        let Some((stamp, rest)) = line.split_once(" UTC | released ") else {
            continue;
        };
        let Some((seq, kind)) = rest.split_once(" requests | ") else {
            continue;
        };
        let stamp = NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S%.f")?.and_utc();
        let _: u32 = seq.parse()?;
        if stamp > now {
            continue;
        }
        first = first.or(Some(stamp));
        let age = now.signed_duration_since(stamp);
        if age >= chrono::TimeDelta::zero() && age < chrono::TimeDelta::minutes(5) {
            five = five.saturating_add(1);
            if age < chrono::TimeDelta::minutes(1) {
                minute = minute.saturating_add(1);
            }
        }
        if let Some(t) = previous {
            let gap = stamp
                .signed_duration_since(t)
                .num_microseconds()
                .context("Timestamp range")?;
            shortest = Some(shortest.map_or(gap, |s| s.min(gap)));
            if gap < gap_for(count, gap_floor) {
                violations = violations.saturating_add(1);
            }
            if gap < 1_000_000 {
                short = short.saturating_add(1);
            }
        }
        if start.is_some_and(|t| stamp >= t) {
            current = current.saturating_add(1);
        }
        count = count.saturating_add(1);
        previous = Some(stamp);
        last_kind = Some(kind.to_owned());
    }
    let span = first.map_or(0, |start| now.signed_duration_since(start).num_seconds());
    let age = previous.map(|t| now.signed_duration_since(t).num_seconds());
    let active = checks["running"]
        .as_u64()
        .is_some_and(|n| (1..=slots).contains(&n))
        && checks["phase"] == "running";
    let observation = if !active {
        "no_active_page"
    } else if current == 0 {
        "awaiting_first_release"
    } else if age.is_some_and(|n| (0..60).contains(&n)) {
        "recent_request"
    } else {
        "no_recent_request"
    };
    let minute_saves = completed_window(checks, "saved_60s", minute, span, 60);
    let five_saves = completed_window(checks, "saved_300s", five, span, 300);
    Ok(
        json!({"observation":observation,"throughput_60s":minute_saves,"throughput_300s":five_saves,"releases_in_log":count,"releases_since_latest_start":current,
        "observed_at":now,"first_release":first,"last_60s":minute,"last_300s":five,
        "rps_60s":(span>=60).then_some(f64::from(minute)/60.0),"rps_300s":(span>=300).then_some(f64::from(five)/300.0),
        "recent_first_same_origin_xhr_200":timing.stats(),"last_release":previous,"seconds_since_release":age,"last_kind":last_kind,
        "current_gap_us":gap_for(count,gap_floor),"minimum_gap_us":shortest,"gaps_under_one_second":short,"slots":slots,"gap_floor_us":gap_floor,"pacing_violations":violations}),
    )
}

fn completed_window(checks: &Value, key: &str, releases: u32, span: i64, seconds: u32) -> Value {
    let Some(pages) = checks.get(key).and_then(Value::as_u64) else {
        return Value::Null;
    };
    if span < i64::from(seconds) || seconds == 0 {
        return Value::Null;
    }
    let Some(rate) = u32::try_from(pages)
        .ok()
        .map(|n| f64::from(n) / f64::from(seconds))
    else {
        return Value::Null;
    };
    json!({"requests": releases, "saved_pages":pages, "pages_per_second":rate,
        "one_page_per_second_met":pages>=u64::from(seconds),
        "two_requests_per_second_met":releases>=seconds.saturating_mul(2),
        "ten_requests_per_second_met":u64::from(releases)==u64::from(seconds)*10})
}

const COVERAGE: &str = r"
SELECT jsonb_build_object(
 'jurisdictions', count(*),
 'three_sports',count(*) FILTER (WHERE indoor>0 AND outdoor>0 AND xc>0),
 'team_pages',sum(total),
 'by_state',jsonb_object_agg(state,jsonb_build_object('outdoor',outdoor,'indoor',indoor,'xc',xc,'saved',saved))
) FROM (
 SELECT state,count(*) total,
 count(*) FILTER(WHERE url LIKE '%/track-and-field-indoor/%') indoor,
 count(*) FILTER(WHERE url LIKE '%/track-and-field-outdoor/%') outdoor,
 count(*) FILTER(WHERE url LIKE '%/cross-country/%') xc,
 count(*) FILTER(WHERE status='saved') saved
 FROM slate_athletic.browser_pages WHERE state<>'' GROUP BY state
) a";
const WINDOW: &str = r"
WITH recent AS (
 SELECT started,finished,requests,receipt->>'capture_source' AS source,jsonb_array_length(receipt->'rows') AS n,attempts
 FROM slate_athletic.browser_pages WHERE status='saved'
 ORDER BY finished DESC LIMIT 101
), samples AS (
 SELECT *,lead(finished) OVER(ORDER BY finished DESC) AS prev FROM recent
), warm AS (
 SELECT *,sum(CASE WHEN source='signed_pagination' AND attempts=1 AND prev IS NOT NULL AND started-prev<interval '15 seconds' THEN 0 ELSE 1 END) OVER(ORDER BY finished DESC) AS breaks FROM samples
)
 SELECT jsonb_build_object('pages',count(*),'rows',sum(n),'requests',sum(requests),'elapsed',extract(epoch FROM max(finished)-min(prev)),
 'mean_between_pages_ms',CASE WHEN min(started-prev)>=interval '0 seconds' THEN round(avg(extract(epoch FROM started-prev))*1000,1) END,
 'mean_page_duration_ms',round(avg(extract(epoch FROM finished-started))*1000,1),
 'through',max(finished),'pages_per_second',round(count(*)/nullif(extract(epoch FROM max(finished)-min(prev)),0),4),
 'pages_per_hour',round(count(*)*3600/nullif(extract(epoch FROM max(finished)-min(prev)),0)),
 'requests_per_second',round(sum(requests)/nullif(extract(epoch FROM max(finished)-min(prev)),0),4)) FROM warm WHERE breaks=0";
const CATALOG: &str = r"SELECT jsonb_build_object(
 'track_controls',(SELECT jsonb_object_agg(status,n) FROM (SELECT status,count(*) n FROM slate_athletic.ranking_menu GROUP BY status) q),
 'track_labels',count(DISTINCT label),'groups',count(DISTINCT category),
 'published_division_seasons',(SELECT count(distinct(discipline,season)) FROM slate_athletic.season_discovery),
 'teams',(SELECT jsonb_object_agg(priority,n) FROM (SELECT priority,count(*) n FROM slate_athletic.browser_pages WHERE status='pending' AND url LIKE '%/team/%' GROUP BY priority) q),
 'track_block',(SELECT reason FROM slate_athletic.ranking_menu WHERE status='blocked' ORDER BY updated DESC LIMIT 1)) FROM slate_athletic.ranking_menu";
const CHECKS: &str = r"
SELECT jsonb_build_object('measured',now(),
 'phase',(SELECT phase FROM slate_athletic.browser_control WHERE id=1),
 'pending',count(*) FILTER (WHERE status='pending'),
 'running',count(*) FILTER (WHERE status='running'),
 'stop_reason',(SELECT reason FROM slate_athletic.browser_pages WHERE status='blocked' ORDER BY finished DESC LIMIT 1),
 'review_pages',count(*) FILTER(WHERE status='review'),
 'stopped',count(*) FILTER (WHERE status='blocked'),
 'saved',count(*) FILTER (WHERE status='saved'),
 'completed_page_requests',coalesce(sum(requests),0),
 'repeated_attempts',count(*) FILTER (WHERE attempts>1),
 'reviewed_repeats',count(*) FILTER (WHERE attempts=1+cardinality(array_positions($1::text[],url)) AND attempts>1),
 'unexpected_repeats',count(*) FILTER (WHERE attempts>1 AND NOT (attempts=1+cardinality(array_positions($1::text[],url)) AND attempts>1)),
 'rows_saved',coalesce(sum(jsonb_array_length(receipt->'rows')),0),
 'saved_60s',count(*) FILTER(WHERE status='saved' AND finished>now()-interval '60 seconds' AND finished<=now()),
 'saved_300s',count(*) FILTER(WHERE status='saved' AND finished>now()-interval '300 seconds' AND finished<=now()),
 'last_hour_pages',count(*) FILTER(WHERE status='saved' AND finished>=now()-interval '1 hour'),
 'last_hour_rows',coalesce(sum(jsonb_array_length(receipt->'rows')) FILTER(WHERE status='saved' AND finished>=now()-interval '1 hour'),0),
 'warm_pages',count(*) FILTER(WHERE status='saved' AND receipt->>'capture_source'='signed_pagination'),
 'warm_rows',coalesce(sum(jsonb_array_length(receipt->'rows')) FILTER(WHERE status='saved' AND receipt->>'capture_source'='signed_pagination'),0),
 'warm_requests',coalesce(sum(requests) FILTER(WHERE status='saved' AND receipt->>'capture_source'='signed_pagination'),0),
 'first_warm_start',min(started) FILTER(WHERE status='saved' AND receipt->>'capture_source'='signed_pagination'),
 'rankings_pending',count(*) FILTER(WHERE status='pending' AND url LIKE '%/rankings/list/%'),
 'last_start',max(started),
 'last_finish',max(finished),
 'minimum_page_gap_seconds',(SELECT min(extract(epoch FROM started-previous)) FROM
 (SELECT started,lag(started) OVER(ORDER BY started) previous FROM slate_athletic.browser_pages WHERE started IS NOT NULL) times),
 'active_or_next_page',(SELECT url FROM slate_athletic.browser_pages WHERE status IN ('running','pending','blocked') ORDER BY CASE status WHEN 'blocked' THEN 0 WHEN 'running' THEN 1 ELSE 2 END,priority,url LIMIT 1))
 FROM slate_athletic.browser_pages";

async fn verify_captures(db: &mut PgConnection, folder: &std::path::Path) -> Result<Value> {
    use futures::TryStreamExt;
    use sha2::{Digest, Sha256};
    use std::collections::{BTreeMap, BTreeSet};
    let mut pages=sqlx::query_as::<_,(String,Value)>("SELECT url,receipt FROM slate_athletic.browser_pages WHERE status='saved' AND url LIKE '%/rankings/list/%' ORDER BY url").fetch(db);
    let mut lists = BTreeMap::<String, BTreeSet<u64>>::new();
    let mut signatures = BTreeSet::new();
    let mut athletes = BTreeSet::new();
    let mut marks = 0_usize;
    let mut total = 0_usize;
    while let Some((url, receipt)) = pages.try_next().await? {
        let file = folder.join(format!(
            "track-batch-signed-{:x}.ndjson",
            Sha256::digest(url.as_bytes())
        ));
        let saved: Value = serde_json::from_reader(BufReader::new(File::open(file)?))?;
        ensure!(
            saved == receipt && saved.get("url") == Some(&json!(url)),
            "Database and capture disagree"
        );
        let (key, number) = match url.rsplit_once("&page=") {
            Some((k, p)) => (k, p.parse::<u64>()?),
            None => (url.as_str(), 1),
        };
        ensure!(
            lists.entry(key.to_owned()).or_default().insert(number),
            "Duplicate page"
        );
        let rows = saved
            .get("rows")
            .and_then(Value::as_array)
            .context("Missing ranking rows")?;
        let ids = rows
            .iter()
            .map(|r| {
                r.get(1)
                    .and_then(Value::as_str)
                    .context("Missing athlete ID")?
                    .parse::<u64>()
                    .map_err(anyhow::Error::from)
            })
            .collect::<Result<Vec<_>>>()?;
        ensure!(
            !ids.is_empty()
                && signatures.insert((key.to_owned(), Sha256::digest(serde_json::to_vec(&ids)?))),
            "Repeated or empty table"
        );
        ensure!(
            ids.iter().collect::<BTreeSet<_>>().len() == ids.len(),
            "Repeated athlete within ranking page"
        );
        total = total.saturating_add(ids.len());
        athletes.extend(ids);
        marks = marks.saturating_add(
            saved
                .get("marks")
                .and_then(Value::as_array)
                .context("Missing marks")?
                .len(),
        );
    }
    let ranges=lists.into_iter().map(|(k,v)|json!({"list":k,"from":v.first(),"through":v.last(),"pages":v.len(),"internal_gaps":v.iter().zip(v.iter().skip(1)).filter(|(a,b)|a.checked_add(1)!=Some(**b)).count()})).collect::<Vec<_>>();
    Ok(
        json!({"verified":signatures.len(),"rows":total,"marks":marks,"distinct_ids":athletes.len(),"lists":ranges}),
    )
}
async fn reviewed_urls(db: &mut PgConnection) -> Result<Vec<String>> {
    let mut reviewed = Vec::<String>::new();
    let (trials,reviews):(bool,bool)=sqlx::query_as("SELECT to_regclass('slate_athletic.browser_trials') IS NOT NULL,to_regclass('slate_athletic.browser_trial_reviews') IS NOT NULL").fetch_one(&mut *db).await?;
    if trials {
        reviewed.extend(sqlx::query_scalar::<_,String>("SELECT url FROM slate_athletic.browser_trials WHERE prior_attempt->>'attempts'='1' AND prior_attempt->>'url'=url AND prior_attempt->>'reason'='Missing ranking pagination'").fetch_all(&mut *db).await?);
    }
    if reviews {
        reviewed.extend(sqlx::query_scalar::<_,String>("SELECT url FROM slate_athletic.browser_trial_reviews WHERE failed_attempt->>'attempts'='1' AND failed_attempt->>'url'=url AND failed_attempt->>'status'='blocked' AND reason<>''").fetch_all(&mut *db).await?);
    }
    let diagnostics: bool =
        sqlx::query_scalar("SELECT to_regclass('slate_athletic.browser_diagnostics') IS NOT NULL")
            .fetch_one(&mut *db)
            .await?;
    if diagnostics {
        reviewed.extend(sqlx::query_scalar::<_,String>("SELECT url FROM slate_athletic.browser_diagnostics WHERE prior_attempt->>'attempts'=attempt::text AND prior_attempt->>'url'=url AND prior_attempt->>'status'='blocked'").fetch_all(&mut *db).await?);
    }

    Ok(reviewed)
}
async fn directory_status(db: &mut PgConnection, report: &mut Value) -> Result<()> {
    if sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('slate_athletic.ranking_menu') IS NOT NULL",
    )
    .fetch_one(&mut *db)
    .await?
    {
        report.as_object_mut().context("Invalid report")?.insert(
            "directory".into(),
            sqlx::query_scalar::<_, Value>(CATALOG)
                .fetch_one(&mut *db)
                .await?,
        );
    }
    if sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('slate_athletic.national_classes') IS NOT NULL",
    )
    .fetch_one(&mut *db)
    .await?
    {
        let scope:Value=sqlx::query_scalar(r"SELECT jsonb_build_object(
        'classes',array_agg(distinct graduation ORDER BY graduation),
        'division_seasons',count(distinct (discipline,season)),
        'outside_scope',(SELECT count(*) FROM slate_athletic.browser_pages WHERE status='outside_scope'),
        'class_guard',EXISTS(SELECT 1 FROM pg_trigger WHERE tgrelid='slate_athletic.browser_pages'::regclass AND tgname='national_class_filter' AND tgenabled IN ('O','A')),
        'track_filters',(SELECT count(*) FROM slate_athletic.ranking_targets),
        'outside_rankings',(SELECT count(*) FROM slate_athletic.browser_pages WHERE status IN ('pending','running') AND url LIKE '%/rankings/list/%' AND NOT slate_athletic.class_eligible(url))) FROM slate_athletic.national_classes").fetch_one(&mut *db).await?;
        report
            .as_object_mut()
            .context("Invalid report")?
            .insert("scope".into(), scope);
    }

    Ok(())
}
fn local_options() -> Result<PgConnectOptions> {
    dotenvy::from_path(
        std::env::args()
            .nth(1)
            .context("Local project environment required")?,
    )
    .map_err(|_| anyhow::anyhow!("Local project environment unavailable"))?;
    let options = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid configuration"))?
        .options([
            ("default_transaction_read_only", "on"),
            ("statement_timeout", "30000"),
        ]);
    ensure!(
        options.get_socket().is_some()
            || matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    Ok(options)
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let options = local_options()?;
    let mut db = PgConnection::connect_with(&options).await?;
    sqlx::query("BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut db)
        .await?;
    let reviewed = reviewed_urls(&mut db).await?;
    let checks: Value = sqlx::query_scalar(CHECKS)
        .bind(reviewed)
        .fetch_one(&mut db)
        .await?;
    let coverage: Value = sqlx::query_scalar(COVERAGE).fetch_one(&mut db).await?;
    let database: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('database',current_database(),'version',current_setting('server_version'),'port',current_setting('port')::int,'schema','slate_athletic','table','browser_pages','last_saved',max(finished),'saved_receipts',count(receipt)) FROM slate_athletic.browser_pages WHERE status='saved'"
    ).fetch_one(&mut db).await?;
    let mut report = json!({"monitor":checks,"coverage":coverage,"postgresql":database});
    report.as_object_mut().context("Invalid report")?.insert(
        "recent_warm".into(),
        sqlx::query_scalar::<_, Value>(WINDOW)
            .fetch_one(&mut db)
            .await?,
    );
    directory_status(&mut db, &mut report).await?;
    if let Some(path) = std::env::args_os().nth(3) {
        if sqlx::query_scalar::<_, bool>(
            "SELECT to_regclass('slate_athletic.national_class_results') IS NOT NULL",
        )
        .fetch_one(&mut db)
        .await?
        {
            let classes: Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(t ORDER BY graduation,source),'[]'::jsonb) FROM (SELECT graduation,source,count(*) AS rows,count(distinct athlete_id) AS athletes FROM slate_athletic.national_class_results GROUP BY graduation,source) t").fetch_one(&mut db).await?;
            report
                .as_object_mut()
                .context("Invalid report")?
                .insert("signed_class_results".into(), classes);
        }
        let audit = verify_captures(&mut db, std::path::Path::new(&path)).await?;
        report
            .as_object_mut()
            .context("Invalid report")?
            .insert("audit".into(), audit);
    }
    sqlx::query("COMMIT").execute(&mut db).await?;
    db.close().await?;
    if let Some(log) = std::env::args_os().nth(2) {
        let measured = checks
            .get("measured")
            .and_then(Value::as_str)
            .context("Missing snapshot time")?
            .parse()?;
        let stats = progress(BufReader::new(File::open(log)?), &checks, measured)?;
        report
            .as_object_mut()
            .context("Invalid status report")?
            .insert("worker".into(), stats);
    }
    println!("{}", serde_json::to_string_pretty(&report)?);
    let slots = report
        .pointer("/worker/slots")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    ensure!(
        report
            .pointer("/worker/pacing_violations")
            .is_none_or(|n| n == 0),
        "Request releases exceed configured rate"
    );
    ensure!(
        checks.get("unexpected_repeats") == Some(&json!(0))
            && checks
                .get("running")
                .and_then(Value::as_u64)
                .is_some_and(|n| n <= slots)
            && checks
                .get("minimum_page_gap_seconds")
                .and_then(Value::as_f64)
                .is_none_or(|n| slots > 1
                    || n >= 12.5
                    || (report
                        .pointer("/worker/minimum_gap_us")
                        .and_then(Value::as_u64)
                        .is_some_and(|us| us > 1_000_000)
                        && checks
                            .get("warm_pages")
                            .and_then(Value::as_u64)
                            .is_some_and(|warm| warm > 0))),
        "Check pacing and page leases"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_serial_requests_when_timing_then_keep_last_twenty_successful_first_party_page_requests()
    -> Result<()> {
        let mut timing = DataTiming::default();
        for i in 1..=21 {
            timing.observe("Dispatch XHR | SameOrigin | pending 0")?;
            timing.observe("2026-12-18 04:00:00.000 UTC | released 1 requests | XHR")?;
            timing.observe(&format!(
                "2026-12-18 04:00:{i:02}.000 UTC | Response 200 | XHR"
            ))?;
        }
        for (asset, seq, code) in [
            ("Restricted", 1, 200),
            ("SameOrigin", 2, 200),
            ("SameOrigin", 1, 429),
        ] {
            timing.observe(&format!("Dispatch XHR | {asset} | pending 0"))?;
            timing.observe(&format!(
                "2026-12-18 04:00:32.000 UTC | released {seq} requests | XHR"
            ))?;
            timing.observe(&format!(
                "2026-12-18 04:00:33.000 UTC | Response {code} | XHR"
            ))?;
        }
        assert_eq!(
            timing.stats(),
            json!({"samples":20,"mean_ms":11500,"min_ms":2000,"max_ms":21000})
        );
        Ok(())
    }
    #[test]
    fn given_running_reservation_when_releases_stop_then_report_age_and_ignore_unrelated_lines()
    -> Result<()> {
        let log=b"2026-12-18 04:00:25.907596 UTC | released 1 requests | Document\n2026-12-18 04:00:26.236757 UTC | signal unknown | ready loading | released 1 | idle false\n2026-12-18 04:00:27.409501 UTC | released 2 requests | XHR\n";
        let mut checks =
            json!({"last_start":"2026-12-18T04:00:13.335476+00:00","phase":"running","running":1});
        let now = "2026-12-18T04:01:28Z".parse()?;
        let status = progress(&log[..], &checks, now)?;
        assert_eq!(status["observation"], "no_recent_request");
        assert_eq!(status["releases_since_latest_start"], 2);
        assert_eq!(status["minimum_gap_us"], 1_501_905);
        assert_eq!(status["seconds_since_release"], 60);
        assert_eq!(status["last_kind"], "XHR");
        checks["last_start"] = json!("2026-12-18T04:01:24Z");
        assert_eq!(
            progress(&log[..], &checks, now)?["observation"],
            "awaiting_first_release"
        );
        checks["running"] = json!(0);
        assert_eq!(
            progress(&log[..], &checks, now)?["observation"],
            "no_active_page"
        );
        Ok(())
    }
    #[test]
    fn given_concurrent_saves_when_counting_then_use_the_same_snapshot_for_both_rates() -> Result<()>
    {
        let log = b"Shared request budget | gap_us 500000 | slots 8\n2026-12-18 12:00:00.000 UTC | released 1 requests | Document\n2026-12-18 12:00:01.000 UTC | released 1 requests | XHR\n2026-12-18 12:01:00.001 UTC | released 2 requests | XHR\n";
        let report = progress(
            &log[..],
            &json!({"saved_60s":60,"saved_300s":70}),
            "2026-12-18T12:01:00Z".parse()?,
        )?;
        assert_eq!(
            report["throughput_60s"],
            json!({"requests":1,"saved_pages":60,"pages_per_second":1.0,"one_page_per_second_met":true,"two_requests_per_second_met":false,"ten_requests_per_second_met":false})
        );
        assert_eq!(report["throughput_300s"], Value::Null);
        let busy = completed_window(&json!({"saved_60s":0}), "saved_60s", 120, 62, 60);
        assert_eq!(busy["two_requests_per_second_met"], true);
        assert_eq!(busy["one_page_per_second_met"], false);
        Ok(())
    }
    #[test]
    fn given_a_ten_rps_ceiling_when_measuring_then_only_exact_full_windows_meet_the_target() {
        for seconds in [60_u32, 300] {
            let target = seconds * 10;
            for (n, expected) in [(target - 1, false), (target, true), (target + 1, false)] {
                let window =
                    completed_window(&json!({"pages":0}), "pages", n, i64::from(seconds), seconds);
                assert_eq!(window["ten_requests_per_second_met"], expected);
                assert_eq!(window["one_page_per_second_met"], false);
            }
            assert!(
                completed_window(
                    &json!({"pages":1}),
                    "pages",
                    target,
                    i64::from(seconds) - 1,
                    seconds
                )
                .is_null()
            );
        }
    }
    #[test]
    fn given_a_ramp_when_counting_then_reject_early_or_excess_releases() -> Result<()> {
        assert_eq!(limits("100000 | slots 8")?, (8, 100_000));
        assert!(limits("99999 | slots 8").is_err());
        assert_eq!(limits("100000 | slots 20")?, (20, 100_000));
        assert!(limits("100000 | slots 21").is_err());
        assert!(limits("500000 | slots 20").is_err());
        assert_eq!(gap_for(60, 100_000), 500_000);
        assert_eq!(gap_for(61, 100_000), 200_000);
        assert_eq!(gap_for(210, 100_000), 200_000);
        assert_eq!(gap_for(211, 100_000), 100_000);
        assert_eq!(gap_for(211, 500_000), 500_000);
        let log=b"Shared request budget | gap_us 100000 | slots 8\n2026-12-18 12:00:00.000 UTC | released 1 requests | XHR\n2026-12-18 12:00:00.100 UTC | released 1 requests | XHR\n";
        let stats = progress(&log[..], &json!({}), "2026-12-18T12:01:00Z".parse()?)?;
        assert_eq!(stats["pacing_violations"], 1);
        Ok(())
    }
    #[test]
    fn given_a_partial_window_when_reporting_rates_then_wait_for_full_minutes() -> Result<()> {
        let log=b"2026-12-18 12:00:00.000 UTC | released 1 requests | XHR\n2026-12-18 12:00:01.100 UTC | released 2 requests | XHR\n";
        let report = progress(&log[..], &json!({}), "2026-12-18T12:01:00Z".parse()?)?;
        assert_eq!(report["last_60s"], 1);
        assert_eq!(report["rps_60s"], json!(1.0 / 60.0));
        assert_eq!(report["last_300s"], 2);
        assert_eq!(report["rps_300s"], Value::Null);
        Ok(())
    }
    #[test]
    fn given_shared_clock_when_spacing_then_reject_bursts_under_half_a_second() -> Result<()> {
        let log=b"Shared request budget | gap_us 500000 | slots 8\n2026-12-17 23:59:59.6 UTC | released 1 requests | Document\n2026-12-18 00:00:00.1 UTC | released 1 requests | XHR\n2026-12-18 00:00:00.599 UTC | released 2 requests | XHR\n";
        let status = progress(
            &log[..],
            &json!({"phase":"running","running":6,"last_start":"2026-12-17T23:59:59Z"}),
            "2026-12-18T00:00:01Z".parse()?,
        )?;
        assert_eq!(status["observation"], "recent_request");
        assert_eq!(status["slots"], 8);
        assert_eq!(status["pacing_violations"], 1);
        assert_eq!(status["gaps_under_one_second"], 2);
        Ok(())
    }
    #[test]
    fn given_two_releases_across_midnight_when_too_close_then_report_violation() -> Result<()> {
        let log=b"2026-12-17 23:59:59.6 UTC | released 1 requests | Document\n2026-12-18 00:00:00.01 UTC | released 2 requests | XHR\n";
        let checks = json!({"last_start":"2026-12-17T23:59:30Z","phase":"running","running":1});
        let status = progress(&log[..], &checks, "2026-12-18T00:00:01Z".parse()?)?;
        assert_eq!(status["observation"], "recent_request");
        assert_eq!(status["gaps_under_one_second"], 1);
        assert_eq!(status["minimum_gap_us"], 410_000);
        Ok(())
    }
}
