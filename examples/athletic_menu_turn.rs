use anyhow::{Context, Result, ensure};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::str::FromStr;

const INSTALL: &str = r"
CREATE FUNCTION slate_athletic.yield_menu_to_rankings() RETURNS trigger LANGUAGE plpgsql AS $fn$
DECLARE latest timestamptz;
BEGIN
 SELECT max(updated) INTO latest FROM slate_athletic.ranking_menu
 WHERE sport=NEW.sport AND status IN ('resolved','review');
 IF latest IS NOT NULL AND NOT EXISTS (
   SELECT FROM slate_athletic.browser_pages WHERE status='saved' AND finished>latest
   AND url LIKE 'https://www.athletic.net/%/rankings/list/%'
 ) AND EXISTS (
   SELECT FROM slate_athletic.browser_pages p
   WHERE p.status='pending' AND p.attempts=0 AND p.priority<100
   AND p.url LIKE 'https://www.athletic.net/TrackAndField/rankings/list/%'
   AND EXISTS (SELECT FROM slate_athletic.national_classes c
     WHERE c.discipline=NEW.sport AND c.division::text=split_part(p.url,'/',7))
 ) THEN RETURN NULL;
 END IF;
 RETURN NEW;
END
$fn$;
CREATE TRIGGER yield_menu_to_rankings BEFORE UPDATE OF status ON slate_athletic.ranking_menu
FOR EACH ROW WHEN (OLD.status='pending' AND NEW.status='running')
EXECUTE FUNCTION slate_athletic.yield_menu_to_rankings()";

const REMOVE: &str = r"
DROP TRIGGER yield_menu_to_rankings ON slate_athletic.ranking_menu;
DROP FUNCTION slate_athletic.yield_menu_to_rankings()";

async fn connect(path: std::ffi::OsString) -> Result<PgConnection> {
    dotenvy::from_path(path).map_err(|_| anyhow::anyhow!("Local settings required"))?;
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid local connection"))?;
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local only"
    );
    Ok(PgConnection::connect_with(&opts).await?)
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let mut db = connect(args.next().context("Specify local settings")?).await?;
    let mode = args.next().context("Specify check, install or remove")?;
    ensure!(
        args.next().is_none() && (mode == "check" || mode == "install" || mode == "remove"),
        "Unknown operation"
    );
    let mut tx = db.begin().await?;
    sqlx::raw_sql("SET LOCAL lock_timeout='2s';SET LOCAL statement_timeout='5s'")
        .execute(&mut *tx)
        .await?;
    let phase: String = sqlx::query_scalar(
        "SELECT phase FROM slate_athletic.browser_control WHERE id=1 FOR UPDATE",
    )
    .fetch_one(&mut *tx)
    .await?;
    let counts:(i64,i64,i64,i64)=sqlx::query_as("SELECT count(*),count(*) FILTER(WHERE status='pending'),count(*) FILTER(WHERE status='running'),count(*) FILTER(WHERE status='blocked') FROM slate_athletic.ranking_menu").fetch_one(&mut *tx).await?;
    ensure!(
        mode == "remove"
            || (matches!(phase.as_str(), "running" | "ready") && counts.0 > 0 && counts.3 == 0),
        "Inspect queue state"
    );
    sqlx::raw_sql(if mode == "remove" { REMOVE } else { INSTALL })
        .execute(&mut *tx)
        .await?;
    if mode == "check" {
        tx.rollback().await?;
    } else {
        tx.commit().await?;
    }
    db.close().await?;
    println!(
        "Mode {} | phase {phase} | controls {} | pending {} | running {} | blocked {}",
        mode.display(),
        counts.0,
        counts.1,
        counts.2,
        counts.3
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires local PostgreSQL and SLATE_TEST_ENV"]
    async fn given_a_menu_and_more_rankings_when_a_filter_finishes_then_let_rankings_run_without_dropping_controls()
    -> Result<()> {
        let mut db = connect(std::env::var_os("SLATE_TEST_ENV").context("Local settings")?).await?;
        let mut tx = db.begin().await?;
        sqlx::raw_sql("CREATE TEMP TABLE ranking_menu(sport text,label text,status text,updated timestamptz) ON COMMIT DROP;
        CREATE TEMP TABLE browser_pages(url text,priority int,attempts int,status text,finished timestamptz) ON COMMIT DROP;
        CREATE TEMP TABLE national_classes(discipline text,division int) ON COMMIT DROP;
        INSERT INTO pg_temp.national_classes VALUES('Outdoor',168416),('Indoor',173005);
        INSERT INTO pg_temp.ranking_menu VALUES('Outdoor','A','pending',now()),('Outdoor','B','pending',now()),('Indoor','C','pending',now()),('Outdoor','D','pending',now());
        INSERT INTO pg_temp.browser_pages VALUES('https://www.athletic.net/TrackAndField/rankings/list/168416/f/hj?grades=11',6,0,'pending',NULL);").execute(&mut *tx).await?;
        let install = INSTALL.replace("slate_athletic.", "pg_temp.");
        sqlx::raw_sql(sqlx::AssertSqlSafe(install.as_str()))
            .execute(&mut *tx)
            .await?;
        let claim = "UPDATE pg_temp.ranking_menu SET status='running' WHERE status='pending' AND label=$1 RETURNING label";
        for (label, expected) in [("A", true), ("B", false), ("C", true)] {
            let seen: Option<String> = sqlx::query_scalar(claim)
                .bind(label)
                .fetch_optional(&mut *tx)
                .await?;
            assert_eq!(seen.as_deref(), expected.then_some(label));
            sqlx::query("UPDATE pg_temp.ranking_menu SET status='review',updated=clock_timestamp() WHERE status='running'").execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO pg_temp.browser_pages VALUES ('https://www.athletic.net/CrossCountry/rankings/list/1/m/5000?grades=11',4,1,'saved',clock_timestamp())").execute(&mut *tx).await?;
        let restored: String = sqlx::query_scalar(claim)
            .bind("B")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(restored, "B");
        sqlx::raw_sql("UPDATE pg_temp.ranking_menu SET status='resolved',updated=clock_timestamp() WHERE label='B';UPDATE pg_temp.browser_pages SET status='outside_scope' WHERE status='pending'").execute(&mut *tx).await?;
        let last: String = sqlx::query_scalar(claim)
            .bind("D")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(last, "D");
        let remove = REMOVE.replace("slate_athletic.", "pg_temp.");
        sqlx::raw_sql(sqlx::AssertSqlSafe(remove.as_str()))
            .execute(&mut *tx)
            .await?;
        tx.rollback().await?;
        db.close().await?;
        Ok(())
    }
}
