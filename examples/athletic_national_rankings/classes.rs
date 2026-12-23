use super::NationalSeason;
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use sqlx::PgConnection;
use url::Url;

pub fn class(sport: &str, season: u16, grade: u16) -> Option<u16> {
    if !(9..=12).contains(&grade) {
        return None;
    }
    let offset = match sport {
        "XC" if season <= 2026 => 13,
        "Indoor" | "Outdoor" if season <= 2027 => 12,
        _ => return None,
    };
    season.checked_add(offset)?.checked_sub(grade)
}
pub fn includes(e: &super::Event, raw: &str) -> bool {
    Url::parse(raw)
        .ok()
        .and_then(|url| {
            url.query_pairs()
                .find(|(k, _)| k == "grades")
                .and_then(|(_, v)| v.parse().ok())
        })
        .and_then(|grade| class(&e.sport, e.season, grade))
        .is_some()
}
pub fn filters(divisions: &[NationalSeason]) -> Vec<Value> {
    divisions.iter().flat_map(|d|(9..=12).filter_map(move |grade|{
        let graduation=class(&d.sport,d.season,grade)?;
        Some(json!({"sport":d.sport,"season":d.season,"division":d.division,"grade":grade,"graduation":graduation}))
    })).collect()
}
pub const CLASSES: &str = r"
CREATE OR REPLACE VIEW slate_athletic.national_classes AS
 SELECT d.discipline,d.season,d.division,d.sex,g.grade,
 d.season+CASE d.discipline WHEN 'XC' THEN 13 ELSE 12 END-g.grade AS graduation,
 CASE d.discipline WHEN 'XC' THEN 'CrossCountry' ELSE 'TrackAndField' END AS path,
 CASE d.discipline WHEN 'XC' THEN 'cross-country' WHEN 'Indoor' THEN 'track-and-field-indoor' ELSE 'track-and-field-outdoor' END AS slug
 FROM slate_athletic.season_discovery d CROSS JOIN generate_series(9,12) g(grade)
 WHERE d.discipline IN ('XC','Indoor','Outdoor') AND d.sex IN ('Boys','Girls')
 AND d.season<=CASE WHEN d.discipline='XC' THEN 2026 ELSE 2027 END;
CREATE OR REPLACE FUNCTION slate_athletic.class_eligible(address text) RETURNS boolean
LANGUAGE sql STABLE STRICT AS $fn$
 SELECT starts_with(address,'https://www.athletic.net/') AND
 CASE WHEN split_part(address,'/',4)='team' THEN
 EXISTS(SELECT FROM slate_athletic.national_classes d
 WHERE d.slug=split_part(address,'/',6) AND d.season::text=split_part(address,'/',7))
 ELSE split_part(address,'/',5)='rankings' AND split_part(address,'/',6)='list'
 AND EXISTS(SELECT FROM slate_athletic.national_classes d
 WHERE d.path=split_part(address,'/',4) AND d.division::text=split_part(address,'/',7)
 AND CASE WHEN d.sex='Boys' THEN 'm' ELSE 'f' END=split_part(address,'/',8)
 AND d.grade::text=substring(address FROM '[?&]grades=([0-9]+)(&|$)')) END
$fn$;
CREATE OR REPLACE FUNCTION slate_athletic.keep_class_scope() RETURNS trigger LANGUAGE plpgsql AS $fn$
BEGIN
 IF NEW.status='pending' THEN
   IF NOT slate_athletic.class_eligible(NEW.url) THEN RETURN NULL; END IF;
   IF split_part(NEW.url,'/',4)='team' THEN NEW.priority=greatest(NEW.priority,100); END IF;
 END IF;
 RETURN NEW;
END
$fn$";
pub const RESULTS: &str = r"
CREATE OR REPLACE VIEW slate_athletic.national_class_results AS
 WITH ranked AS (
 SELECT s.graduation,s.discipline,s.season,s.grade,s.sex,
   r.val->>1 AS athlete_id,r.val->>0 AS athlete_name,r.val->>2 AS team_id,
   'ranking'::text AS source,b.url AS source_url
 FROM slate_athletic.browser_pages b JOIN slate_athletic.national_classes s
 ON s.path=split_part(b.url,'/',4) AND s.division::text=split_part(b.url,'/',7)
 AND s.grade::text=substring(b.url FROM '[?&]grades=([0-9]+)(&|$)')
 AND CASE WHEN s.sex='Boys' THEN 'm' ELSE 'f' END=split_part(b.url,'/',8)
 AND s.season::text=b.receipt->>'season' AND lower(s.discipline)=b.receipt->>'competition'
 CROSS JOIN LATERAL jsonb_array_elements(b.receipt->'rows') r(val)
 WHERE b.status='saved' AND b.receipt->>'kind'='ranking' AND r.val->>3=s.grade::text
 AND r.val->>1 ~ '^[1-9][0-9]*$'
 ), fallback AS (
 SELECT s.graduation,s.discipline,s.season,s.grade,NULL::text AS sex,
   r.val->>1 AS athlete_id,r.val->>0 AS athlete_name,split_part(b.url,'/',5) AS team_id,
   'team-records'::text AS source,b.url AS source_url
 FROM slate_athletic.browser_pages b JOIN (SELECT DISTINCT discipline,slug,season,grade,graduation FROM slate_athletic.national_classes) s
 ON s.slug=split_part(b.url,'/',6) AND s.season::text=split_part(b.url,'/',7)
 AND s.season::text=b.receipt->>'season'
 CROSS JOIN LATERAL jsonb_array_elements(b.receipt->'rows') r(val)
 WHERE b.status='saved' AND b.receipt->>'kind'='team-records'
 AND (b.receipt->>'grade_basis'='season' OR (s.season=2026 AND s.discipline<>'XC'))
 AND r.val->>2=s.grade::text AND r.val->>3 ~ '^[1-9][0-9]*$' AND r.val->>1 ~ '^[1-9][0-9]*$'
 )
 SELECT * FROM ranked UNION ALL SELECT f.* FROM fallback f
 WHERE NOT EXISTS(SELECT FROM ranked r WHERE r.athlete_id=f.athlete_id AND r.discipline=f.discipline AND r.season=f.season)";
const ENFORCE: &str = r"CREATE OR REPLACE TRIGGER national_class_filter BEFORE INSERT OR UPDATE OF url,status ON slate_athletic.browser_pages
FOR EACH ROW WHEN (NEW.status='pending') EXECUTE FUNCTION slate_athletic.keep_class_scope()";
const DEFER: &str = r"UPDATE slate_athletic.browser_pages SET status='outside_scope',reason='Outside national classes 2027-2030'
 WHERE status='pending' AND attempts=0 AND url LIKE '%/rankings/list/%' AND NOT slate_athletic.class_eligible(url)";
const COUNTS: &str = r"SELECT jsonb_build_object(
 'parked',(SELECT count(*) FROM slate_athletic.browser_pages WHERE status='outside_scope'),
 'ineligible_active',(SELECT count(*) FROM slate_athletic.browser_pages WHERE status IN ('pending','running') AND url LIKE '%/rankings/list/%' AND NOT slate_athletic.class_eligible(url)),
 'ineligible_teams',(SELECT count(*) FROM (SELECT DISTINCT split_part(url,'/',6) slug,split_part(url,'/',7) season FROM slate_athletic.browser_pages WHERE url LIKE '%/team/%' AND status IN ('pending','running')) t WHERE NOT EXISTS(SELECT FROM slate_athletic.national_classes c WHERE c.slug=t.slug AND c.season::text=t.season)),
 'by_graduation',(SELECT jsonb_object_agg(graduation,n) FROM (
 SELECT d.graduation,count(*) n FROM slate_athletic.browser_pages b JOIN slate_athletic.national_classes d ON split_part(url,'/',7)=d.division::text AND d.grade::text=substring(url FROM '[?&]grades=([0-9]+)(&|$)') AND d.path=split_part(url,'/',4) AND CASE WHEN d.sex='Boys' THEN 'm' ELSE 'f' END=split_part(url,'/',8) WHERE b.status='pending' AND b.url LIKE '%/rankings/list/%' GROUP BY d.graduation) totals))";
pub async fn enforce(db: &mut PgConnection, scope: &[Value]) -> Result<Value> {
    let matches:bool=sqlx::query_scalar(r"WITH expected AS (
     SELECT sport,season,division,grade,graduation,sex FROM jsonb_to_recordset($1) s(sport text,season int,division int,grade int,graduation int) CROSS JOIN (VALUES('Boys'),('Girls')) g(sex)),
     actual AS (SELECT discipline,season,division,grade,graduation,sex FROM slate_athletic.national_classes)
     SELECT NOT EXISTS((TABLE expected EXCEPT TABLE actual) UNION ALL (TABLE actual EXCEPT TABLE expected))")
     .bind(json!(scope)).fetch_one(&mut *db).await?;
    ensure!(
        matches,
        "Published season and grade filters differ from the plan"
    );
    let restored=sqlx::query("UPDATE slate_athletic.browser_pages SET status='pending',reason=NULL WHERE status='outside_scope' AND attempts=0 AND receipt IS NULL AND reason='Outside national classes 2027-2030' AND slate_athletic.class_eligible(url)").execute(&mut *db).await?.rows_affected();
    let parked = sqlx::query(DEFER).execute(&mut *db).await?.rows_affected();
    let counts = sqlx::query_scalar::<_, Value>(COUNTS)
        .fetch_one(&mut *db)
        .await?;
    ensure!(
        counts.get("ineligible_active") == Some(&json!(0))
            && counts.get("ineligible_teams") == Some(&json!(0)),
        "Unscoped work remains"
    );
    sqlx::raw_sql(RESULTS).execute(&mut *db).await?;
    sqlx::raw_sql(ENFORCE).execute(&mut *db).await?;
    Ok(json!({"restored":restored,"parked_now":parked,"check":counts}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{Connection, postgres::PgConnectOptions};
    use std::str::FromStr;
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_a_running_queue_when_old_menu_expands_then_include_old_classes_and_prioritize_rankings()
    -> Result<()> {
        dotenvy::from_path(std::env::var("SLATE_TEST_ENV")?)
            .map_err(|_| anyhow::anyhow!("Missing local configuration"))?;
        let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
            .map_err(|_| anyhow::anyhow!("Configuration error"))?;
        ensure!(
            opts.get_socket().is_some()
                || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
            "Local only"
        );
        let mut db = PgConnection::connect_with(&opts).await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE browser_pages(url text primary key,priority int,status text DEFAULT 'pending',receipt jsonb) ON COMMIT DROP;
        CREATE TEMP TABLE season_discovery(discipline text,season int,division int,sex text) ON COMMIT DROP;
        INSERT INTO pg_temp.season_discovery VALUES ('Outdoor',2026,168416,'Girls'),('XC',2023,68585,'Boys'),('Indoor',2004,155591,'Girls');").execute(&mut *tx).await?;
        for template in [CLASSES, RESULTS, ENFORCE] {
            let sql = template.replace("slate_athletic.", "pg_temp.");
            sqlx::raw_sql(sqlx::AssertSqlSafe(sql.as_str()))
                .execute(&mut *tx)
                .await?;
        }
        for (path, priority) in [
            ("TrackAndField/rankings/list/168416/f/hj?grades=12", Some(4)),
            (
                "TrackAndField/rankings/list/168416/f/hj?grades=11&eventType=2&page=3",
                Some(4),
            ),
            (
                "TrackAndField/rankings/list/155591/f/shot?grades=9",
                Some(4),
            ),
            ("CrossCountry/rankings/list/68585/m/5000?grades=9", Some(4)),
            ("CrossCountry/rankings/list/68585/m/5000?grades=10", Some(4)),
            ("CrossCountry/rankings/list/123/m/5000?grades=9", None),
            ("team/200/cross-country/2005", None),
            ("team/200/cross-country/2023/athlete-records", Some(100)),
        ] {
            let outcome: Option<i32> = sqlx::query_scalar(
                "INSERT INTO pg_temp.browser_pages(url,priority) VALUES($1,4) RETURNING priority",
            )
            .bind(format!("https://www.athletic.net/{path}"))
            .fetch_optional(&mut *tx)
            .await?;
            assert_eq!(outcome, priority, "{path}");
        }
        let ranking = json!({"kind":"ranking","competition":"outdoor","season":2026,"rows":[["A","20","200",11],["B","21","200",12]]});
        let team = json!({"kind":"team-records","season":2026,"rows":[["A","20",11,1],["B","21",12,1],["C","22",10,2],["D","23",null,3],["E","24",10,0]]});
        sqlx::query("INSERT INTO pg_temp.browser_pages(url,priority,status,receipt) VALUES ('https://www.athletic.net/TrackAndField/rankings/list/168416/f/hj?grades=11',4,'saved',$1),('https://www.athletic.net/team/200/track-and-field-outdoor/2026/athlete-records',100,'saved',$2)").bind(ranking).bind(team).execute(&mut *tx).await?;
        let rows:Vec<(String,i32,String)>=sqlx::query_as("SELECT athlete_id,graduation,source FROM pg_temp.national_class_results ORDER BY athlete_id").fetch_all(&mut *tx).await?;
        assert_eq!(
            rows,
            vec![
                ("20".into(), 2027, "ranking".into()),
                ("21".into(), 2026, "team-records".into()),
                ("22".into(), 2028, "team-records".into())
            ]
        );
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
}
