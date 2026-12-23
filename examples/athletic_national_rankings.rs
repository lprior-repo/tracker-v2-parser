#[path = "athletic_national_rankings/classes.rs"]
mod classes;
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{
    Connection,
    postgres::{PgConnectOptions, PgConnection},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::File,
    io::{BufRead, BufReader},
    path::Path,
    str::FromStr,
};
use url::Url;

#[derive(Deserialize)]
struct NationalSeason {
    sport: String,
    season: u16,
    division: u32,
}
#[derive(Ord, PartialOrd, PartialEq, Eq, Debug)]
struct Event {
    sport: String,
    season: u16,
    code: String,
    group: Option<String>,
}
fn event(row: &Value) -> Option<Event> {
    let raw = row.get("url")?.as_str()?;
    let url = Url::parse(raw).ok()?;
    let year = u16::try_from(row.get("season").or_else(|| row.get("year"))?.as_u64()?).ok()?;
    let fields = url.path_segments()?.collect::<Vec<_>>();
    let [kind, "rankings", "list", id, "f" | "m", code] = fields.as_slice() else {
        return None;
    };
    let name = row.get("heading")?.as_str()?;
    if !raw.starts_with("https://www.athletic.net/")
        || id.parse::<u32>().is_err()
        || !name.starts_with(&format!("{year} "))
        || !name.contains("Performance List")
        || row.get("rows")?.as_array()?.is_empty()
        || !valid(code)
        || url.fragment().is_some()
    {
        return None;
    }
    let sport = match (*kind, row.get("competition").and_then(Value::as_str)) {
        ("CrossCountry", Some("xc") | None) if name.contains("Cross Country Performance List") => {
            "XC"
        }
        ("TrackAndField", Some("indoor")) if name.contains("Indoor") => "Indoor",
        ("TrackAndField", Some("outdoor")) if !name.contains("Indoor") => "Outdoor",
        _ => return None,
    };
    let groups: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| k == "eventType")
        .map(|(_, v)| v.into_owned())
        .collect();
    if groups.len() > 1 || groups.iter().any(|v| !valid(v)) {
        return None;
    }
    Some(Event {
        sport: sport.to_owned(),
        season: year,
        code: (*code).to_owned(),
        group: groups.into_iter().next(),
    })
}
fn valid(s: &str) -> bool {
    (1..=30).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}
fn team_urls(row: &Value, e: &Event) -> BTreeSet<String> {
    let slug = match e.sport.as_str() {
        "Indoor" => "track-and-field-indoor",
        "Outdoor" => "track-and-field-outdoor",
        "XC" => "cross-country",
        _ => return BTreeSet::new(),
    };
    row.get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get(2).and_then(Value::as_str))
        .filter(|s| s.parse::<u64>().is_ok_and(|n| n > 0 && n.to_string() == *s))
        .map(|id| format!("https://www.athletic.net/team/{id}/{slug}/{}", e.season))
        .collect()
}
fn scan(dir: &Path) -> Result<(BTreeSet<Event>, Vec<String>)> {
    let mut represented = BTreeSet::new();
    let mut events = BTreeSet::new();
    for entry in std::fs::read_dir(dir)? {
        let file = entry?;
        let name = file.file_name();
        let n = name.to_string_lossy();
        if !(n.starts_with("track-batch-") || n == "slate-browser-rankings.ndjson")
            || !n.ends_with(".ndjson")
        {
            continue;
        }
        ensure!(
            file.file_type()?.is_file() && file.metadata()?.len() < 512_000_000,
            "Invalid capture"
        );
        for line in BufReader::new(File::open(file.path())?).lines() {
            let line = line?;
            if line.contains("/rankings/list/") {
                let row: Value = serde_json::from_str(&line)?;
                if let Some(e) = event(&row) {
                    if row
                        .get("url")
                        .and_then(Value::as_str)
                        .is_some_and(|url| classes::includes(&e, url))
                    {
                        represented.extend(team_urls(&row, &e));
                    }
                    events.insert(e);
                }
            }
        }
    }
    Ok((events, represented.into_iter().collect()))
}
fn nationwide(
    events: &BTreeSet<Event>,
    divisions: &[NationalSeason],
) -> Result<BTreeMap<String, i32>> {
    let mut roots = BTreeMap::new();
    for d in divisions {
        let scope = events
            .iter()
            .filter(|e| e.sport == d.sport)
            .map(|e| Event {
                season: d.season,
                sport: e.sport.clone(),
                code: e.code.clone(),
                group: e.group.clone(),
            })
            .collect::<BTreeSet<_>>();
        ensure!(!scope.is_empty(), "Missing initial event for {}", d.sport);
        let priority = match d.season {
            2025 | 2026 => 5,
            2027 => 40,
            season => 2030_i32.saturating_sub(i32::from(season)),
        };
        for url in seeds(&scope, std::slice::from_ref(d))? {
            ensure!(
                roots.insert(url, priority).is_none(),
                "Duplicate national division"
            );
        }
    }
    Ok(roots)
}
fn key(raw: &str) -> Option<String> {
    let mut url = Url::parse(raw).ok()?;
    if url.origin().ascii_serialization() != "https://www.athletic.net" || url.fragment().is_some()
    {
        return None;
    }
    let mut values = BTreeMap::new();
    for (k, v) in url.query_pairs() {
        if !matches!(k.as_ref(), "grades" | "eventType" | "page")
            || values.insert(k.into_owned(), v.into_owned()).is_some()
        {
            return None;
        }
    }
    let grade = values.get("grades")?;
    if !matches!(grade.as_str(), "9" | "10" | "11" | "12") {
        return None;
    }
    url.query_pairs_mut().clear().append_pair("grades", grade);
    if let Some(group) = values.get("eventType").filter(|g| g.as_str() != "0") {
        url.query_pairs_mut().append_pair("eventType", group);
    }
    Some(url.to_string())
}
fn seeds(events: &BTreeSet<Event>, divisions: &[NationalSeason]) -> Result<BTreeSet<String>> {
    let mut urls = BTreeSet::new();
    for e in events {
        let Some(d) = divisions
            .iter()
            .find(|d| d.sport == e.sport && d.season == e.season)
        else {
            continue;
        };
        let path = if d.sport == "XC" {
            "CrossCountry"
        } else {
            "TrackAndField"
        };
        for sex in ["f", "m"] {
            for grade in 9..=12 {
                if classes::class(&d.sport, d.season, grade).is_none() {
                    continue;
                }
                let mut url = Url::parse(&format!(
                    "https://www.athletic.net/{path}/rankings/list/{}/{sex}/{}",
                    d.division, e.code
                ))?;
                url.query_pairs_mut()
                    .append_pair("grades", &grade.to_string());
                if let Some(g) = &e.group {
                    url.query_pairs_mut().append_pair("eventType", g);
                }
                urls.insert(url.to_string());
            }
        }
    }
    Ok(urls)
}
const DIRECTORY: &str = r"
CREATE TABLE IF NOT EXISTS slate_athletic.ranking_menu(
 sport text NOT NULL, category text NOT NULL, label text NOT NULL, priority int NOT NULL,
 status text NOT NULL DEFAULT 'pending', evidence text, reason text, updated timestamptz DEFAULT now(),
 PRIMARY KEY(sport,category,label));
CREATE INDEX IF NOT EXISTS ranking_options ON slate_athletic.ranking_menu(sport,priority,category,label) WHERE status='pending';
CREATE OR REPLACE VIEW slate_athletic.ranking_targets AS
 SELECT m.sport,d.season,d.division,d.sex,d.grade,m.category,m.label,m.status,m.evidence,d.graduation
 FROM slate_athletic.ranking_menu m JOIN slate_athletic.national_classes d ON d.discipline=m.sport";
const OPTIONS: &str = r"INSERT INTO slate_athletic.ranking_menu(sport,category,label,priority)
 SELECT sport,category,label, (CASE WHEN category='Standard' THEN 0 ELSE 10 END)+
 CASE WHEN label=ANY($2) THEN 0 ELSE 1 END
 FROM unnest($1::text[]) x(label) CROSS JOIN (VALUES ('Indoor'),('Outdoor')) AS s(sport)
 CROSS JOIN (VALUES ('Standard'),('Unified'),('Ambulatory'),('Wheelchair'),('Relay Split')) AS g(category)
 ON CONFLICT DO NOTHING";
fn distances() -> Result<BTreeSet<String>> {
    #[derive(Deserialize)]
    struct Distance {
        code: String,
        label: String,
    }
    let items: Vec<Distance> =
        serde_json::from_str(include_str!("../config/runs/athletic-us-hs-xc.json"))?;
    let mut codes = BTreeSet::new();
    for d in items {
        ensure!(
            !d.label.is_empty()
                && d.code.parse::<u32>().is_ok_and(|n| n.to_string() == d.code)
                && codes.insert(d.code),
            "Invalid distance option"
        );
    }
    Ok(codes)
}
fn labels() -> Result<Vec<String>> {
    let items: Vec<String> =
        serde_json::from_str(include_str!("../config/runs/athletic-us-hs-track.json"))?;
    ensure!(
        items
            .iter()
            .all(|s| !s.trim().is_empty() && !s.starts_with("---") && s.len() < 100)
            && items.iter().collect::<BTreeSet<_>>().len() == items.len(),
        "Invalid track label"
    );
    Ok(items)
}
const KNOWN: &str = r"SELECT DISTINCT url FROM slate_athletic.pages WHERE url LIKE '%/rankings/list/%'
 UNION SELECT url FROM slate_athletic.browser_pages WHERE url LIKE '%/rankings/list/%'";
const TIERS: &str = r"SELECT priority,status, CASE WHEN url LIKE '%/team/%' THEN 'team' ELSE 'list' END AS category,count(*)
 FROM slate_athletic.browser_pages GROUP BY 1,2,3 ORDER BY 1,2,3";
fn initial(
    events: &BTreeSet<Event>,
    divisions: &[NationalSeason],
) -> Result<(BTreeMap<String, i32>, BTreeSet<String>)> {
    let mut roots = nationwide(events, divisions)?;
    let codes = distances()?;

    let xc: Vec<_> = divisions
        .iter()
        .filter(|d| d.sport == "XC")
        .map(|d| NationalSeason {
            sport: d.sport.clone(),
            season: d.season,
            division: d.division,
        })
        .collect();
    let extra = codes
        .iter()
        .map(|code| Event {
            sport: "XC".into(),
            season: 2026,
            code: code.clone(),
            group: None,
        })
        .collect();
    for (url, priority) in nationwide(&extra, &xc)? {
        let code = url
            .split('?')
            .next()
            .and_then(|s| s.rsplit('/').next())
            .context("Distance")?;
        let tier = match code {
            "5000" => priority,
            "3000" | "3200" | "4000" | "4828" | "3218" => priority.saturating_add(1),
            _ => priority.saturating_add(50),
        };
        roots.entry(url).or_insert(tier);
    }
    ensure!((1..=200_000).contains(&roots.len()), "Unexpected plan size");

    Ok((roots, codes))
}
async fn enqueue_options(
    db: &mut PgConnection,
    track: &[String],
    track_scopes: usize,
) -> Result<u64> {
    sqlx::raw_sql(classes::CLASSES).execute(&mut *db).await?;
    sqlx::raw_sql(DIRECTORY).execute(&mut *db).await?;
    let main = [
        "200 Meters",
        "400 Meters",
        "800 Meters",
        "1600 Meters",
        "3200 Meters",
        "100 Meters",
        "60 Meter",
        "55 Meter",
        "110m Hurdles",
        "100m Hurdles",
        "300m Hurdles",
        "60m Hurdles",
        "Pole Vault",
        "Shot Put",
        "Long Jump",
        "High Jump",
        "Triple Jump",
        "Discus",
        "Javelin",
        "4x100 Relay",
        "4x400 Relay",
        "4x800 Relay",
    ];
    let directories = sqlx::query(OPTIONS)
        .bind(track)
        .bind(main.as_slice())
        .execute(&mut *db)
        .await?
        .rows_affected();
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM slate_athletic.ranking_targets")
        .fetch_one(&mut *db)
        .await?;
    ensure!(
        usize::try_from(total)? == track_scopes,
        "National season directory mismatch"
    );

    Ok(directories)
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mode = args.next().context("plan or enqueue")?;
    ensure!(
        matches!(mode.as_str(), "plan" | "enqueue"),
        "Expected plan or enqueue"
    );
    dotenvy::from_path(args.next().context("Project env")?)
        .map_err(|_| anyhow::anyhow!("Project configuration unavailable"))?;
    let root = args.next().context("Captures")?;
    let (events, teams) = scan(Path::new(&root))?;
    let divisions: Vec<NationalSeason> =
        serde_json::from_str(include_str!("../config/runs/athletic-us-hs-divisions.json"))?;
    let track = labels()?;
    let (roots, codes) = initial(&events, &divisions)?;
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Configuration error"))?
        .options([("lock_timeout", "2000"), ("statement_timeout", "20000")]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    let mut db = PgConnection::connect_with(&opts).await?;
    let mut tx = db.begin().await?;
    let known = sqlx::query_scalar::<_, String>(KNOWN)
        .fetch_all(&mut *tx)
        .await?
        .into_iter()
        .filter_map(|url| key(&url))
        .collect::<BTreeSet<_>>();
    let candidates = roots
        .iter()
        .filter(|(url, _)| !known.contains(*url))
        .map(|(url, priority)| json!({"url":url,"priority":priority}))
        .collect::<Vec<_>>();
    let mut represented = 0;
    let mut added = 0;
    let mut deferred = 0;
    let mut directories = 0;
    let planned_controls = track.len().saturating_mul(10);
    let mut enforcement = Value::Null;
    let scope = classes::filters(&divisions);
    let track_scopes = scope
        .iter()
        .filter(|d| d.get("sport") != Some(&json!("XC")))
        .count()
        .saturating_mul(10)
        .saturating_mul(track.len());
    if mode == "enqueue" {
        let expect = args
            .next()
            .context("Specify reviewed count")?
            .parse::<usize>()?;
        ensure!(candidates.len() == expect, "Plan changed, review new seeds");
        directories = enqueue_options(&mut tx, &track, track_scopes).await?;
        deferred=sqlx::query("UPDATE slate_athletic.browser_pages SET priority=100 WHERE status='pending' AND attempts=0 AND priority<100 AND url LIKE '%/team/%'").execute(&mut *tx).await?.rows_affected();
        represented=sqlx::query("UPDATE slate_athletic.browser_pages SET priority=101 WHERE url=ANY($1) AND status='pending' AND attempts=0 AND priority=100").bind(&teams).execute(&mut *tx).await?.rows_affected();
        added=sqlx::query("INSERT INTO slate_athletic.browser_pages(url,state,priority) SELECT url,'',priority FROM jsonb_to_recordset($1) AS s(url text,priority int) ON CONFLICT DO NOTHING").bind(json!(candidates)).execute(&mut *tx).await?.rows_affected();
        enforcement = classes::enforce(&mut tx, &scope).await?;
        ensure!(
            usize::try_from(added)? == expect,
            "Queue changed before insert"
        );
    }
    let tiers: Vec<(i32, String, String, i64)> = sqlx::query_as(TIERS).fetch_all(&mut *tx).await?;
    let before_teams:bool=sqlx::query_scalar("SELECT coalesce(max(priority) FILTER(WHERE url LIKE '%/rankings/list/%') < min(priority) FILTER(WHERE url LIKE '%/team/%'),true) FROM slate_athletic.browser_pages WHERE status='pending'").fetch_one(&mut *tx).await?;
    ensure!(
        mode == "plan" || before_teams,
        "Team pages would run ahead of national lists"
    );
    let pending:Vec<(String,i32)>=sqlx::query_as("SELECT url,priority FROM slate_athletic.browser_pages WHERE status='pending' AND url LIKE '%/rankings/list/%' ORDER BY priority,url").fetch_all(&mut *tx).await?;
    let counts: BTreeMap<_, _> = events
        .iter()
        .map(|e| {
            (
                format!(
                    "{} {} {} {}",
                    e.season,
                    e.sport,
                    e.code,
                    e.group.as_deref().map_or("standard", |v| v)
                ),
                e.season,
            )
        })
        .collect();
    tx.commit().await?;
    db.close().await?;
    println!(
        "{}",
        json!({"scope":scope,"enforcement":enforcement,"represented_teams":teams.len(),"reprioritized":represented,"track_labels":track.len(),"xc_distances":codes.len(),"track_scopes":track_scopes,"controls":planned_controls,"added_controls":directories,"observed_events":counts.keys().collect::<Vec<_>>(),"national_starts":roots.len(),"deferred":deferred,"tiers":tiers,"new":candidates,"before_teams":before_teams,"added":added,"pending":pending})
    );
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_classes_when_planning_then_include_only_their_high_school_grades() -> Result<()> {
        let d: Vec<NationalSeason> =
            serde_json::from_str(include_str!("../config/runs/athletic-us-hs-divisions.json"))?;
        let scope = classes::filters(&d);
        assert_eq!(scope.len(), d.len() * 4);
        for (year, count) in [(2027, 12), (2028, 9), (2029, 6), (2030, 3)] {
            assert_eq!(
                scope.iter().filter(|v| v["graduation"] == year).count(),
                count
            );
        }
        assert_eq!(classes::class("XC", 2023, 9), Some(2027));
        assert_eq!(classes::class("XC", 2023, 10), Some(2026));
        assert_eq!(classes::class("Outdoor", 2026, 12), Some(2026));
        assert_eq!(classes::class("Indoor", 2026, 11), Some(2027));
        assert_eq!(classes::class("XC", 2026, 9), Some(2030));
        assert_eq!(classes::class("Indoor", 2027, 9), Some(2030));
        assert_eq!(classes::class("Indoor", 2028, 10), None);
        Ok(())
    }
    #[test]
    fn given_one_ranked_team_when_filling_gaps_then_keep_other_sports_and_seasons_separate() {
        let e = Event {
            sport: "Indoor".into(),
            season: 2026,
            code: "shot".into(),
            group: None,
        };
        let row = json!({"rows":[["","1","25"],["","2","25"],["","3","25/123"],[]]});
        assert_eq!(
            team_urls(&row, &e),
            BTreeSet::from(["https://www.athletic.net/team/25/track-and-field-indoor/2026".into()])
        );
    }
    #[test]
    fn given_published_choices_when_planning_then_keep_unusual_distances_and_field_events()
    -> Result<()> {
        assert_eq!(distances()?.len(), 172);
        assert!(distances()?.contains("4828"));
        assert_eq!(labels()?.len(), 282);
        for label in ["Pole Vault", "Hammer", "4x800 Relay", "100m Hurdles"] {
            assert!(labels()?.iter().any(|s| s == label));
        }
        Ok(())
    }
    #[test]
    fn given_a_page_number_before_group_when_matching_then_keep_the_event_group() {
        let url = "https://www.athletic.net/TrackAndField/rankings/list/168416/m/lj?grades=10";
        assert_eq!(
            key(&format!("{url}&page=3&eventType=2")),
            Some(format!("{url}&eventType=2"))
        );
        assert_eq!(
            key(&format!("{url}&page=3&eventType=0")),
            Some(url.to_string())
        );
        assert_eq!(key(&format!("{url}&grades=9")), None);
    }
    #[test]
    fn given_a_regional_event_when_planning_then_keep_season_sport_and_group_and_use_national_division()
    -> Result<()> {
        let mut row = json!({"url":"https://www.athletic.net/TrackAndField/rankings/list/123/f/lj?grades=10&eventType=3&page=42","heading":"2026 Michigan Top 100 Track & Field Performance List | Long Jump","competition":"outdoor","season":2026,"rows":[[]]});
        let e = event(&row).context("event")?;
        let d: Vec<NationalSeason> =
            serde_json::from_str(include_str!("../config/runs/athletic-us-hs-divisions.json"))?;
        let events = BTreeSet::from([e]);
        let result = seeds(&events, &d)?;
        let outdoor: Vec<_> = d.into_iter().filter(|d| d.sport == "Outdoor").collect();
        assert_eq!(nationwide(&events, &outdoor)?.len(), outdoor.len() * 8);
        assert_eq!(result.len(), 8);
        assert!(result.contains(
            "https://www.athletic.net/TrackAndField/rankings/list/168416/m/lj?grades=11&eventType=3"
        ));
        row["url"] = json!("https://other.example/TrackAndField/rankings/list/123/f/lj?grades=10");
        assert!(event(&row).is_none());
        Ok(())
    }
}
