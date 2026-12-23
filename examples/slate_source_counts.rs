use anyhow::{Result, ensure};
use sqlx::{
    Connection,
    postgres::{PgConnectOptions, PgConnection},
};
use std::str::FromStr;
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    dotenvy::from_path(
        std::env::args()
            .nth(1)
            .ok_or_else(|| anyhow::anyhow!("Local project env required"))?,
    )?;
    let options = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)?.options([
        ("default_transaction_read_only", "on"),
        ("statement_timeout", "180000"),
    ]);
    ensure!(
        options.get_socket().is_some()
            || matches!(options.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    let mut db = PgConnection::connect_with(&options).await?;
    let run = std::env::args()
        .nth(2)
        .ok_or_else(|| anyhow::anyhow!("Run ID required"))?;
    let dbname: String = sqlx::query_scalar("SELECT current_database()::text")
        .fetch_one(&mut db)
        .await?;
    let counts: Vec<(String, i64)> =
        sqlx::query_as("select source::text,count(*) from athlete_sources group by source")
            .fetch_all(&mut db)
            .await?;
    println!("{dbname} {counts:?}");
    for (label, statement) in [
        (
            "Status",
            "SELECT status,count(*) FROM slate_athletic.decisions WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Class",
            "SELECT coalesce(class_evidence,'?'),count(*) FROM slate_athletic.profiles WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Sources",
            "SELECT concat(discipline,' ',season,' ',kind),count(*) FROM slate_athletic.pages WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Mark observations",
            "SELECT concat(sport,' ',season),count(*) FROM slate_athletic.marks WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Distinct IDs with marks",
            "SELECT sport,count(DISTINCT athlete_id) FROM slate_athletic.marks WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Linked Slate IDs with marks",
            "SELECT m.sport,count(DISTINCT m.athlete_id) FROM slate_athletic.marks m JOIN slate_athletic.profiles p USING(run_id,athlete_id) WHERE m.run_id=$1 AND p.slate_row IS NOT NULL GROUP BY 1 ORDER BY 1",
        ),
        (
            "Evidence by jurisdiction",
            "SELECT coalesce(state,'Unknown'),count(*) FROM slate_athletic.profiles WHERE run_id=$1 GROUP BY 1 ORDER BY 1",
        ),
        (
            "Matched profile flags",
            "SELECT coalesce(flags,'None'),count(*) FROM slate_athletic.profiles WHERE run_id=$1 AND slate_row IS NOT NULL GROUP BY 1 ORDER BY 1",
        ),
    ] {
        let values: Vec<(String, i64)> = sqlx::query_as(statement)
            .bind(&run)
            .fetch_all(&mut db)
            .await?;
        println!("{label} {values:?}");
    }
    let class: i32 =
        sqlx::query_scalar("SELECT graduation_year FROM slate_athletic.runs WHERE run_id=$1")
            .bind(&run)
            .fetch_one(&mut db)
            .await?;
    let expected:Vec<(String,i32,String)>=sqlx::query_as("SELECT athlete_id,slate_row,class_evidence FROM slate_athletic.profiles WHERE run_id=$1 AND slate_row IS NOT NULL").bind(&run).fetch_all(&mut db).await?;
    let mut links = std::collections::BTreeMap::new();
    for (id, row, year) in expected {
        ensure!(
            year == class.to_string() && links.insert(row, id).is_none(),
            "Class or duplicate row mismatch"
        );
    }
    let n = links.len();
    let decisions:Vec<(i32,Option<String>,bool)>=sqlx::query_as("SELECT source_row,athlete_id,(track_evidence is not null or xc_evidence is not null) FROM slate_athletic.decisions WHERE run_id=$1 ORDER BY source_row").bind(&run).fetch_all(&mut db).await?;
    for (i, (row, id, source)) in decisions.iter().enumerate() {
        ensure!(
            usize::try_from(*row)? == i.saturating_add(2)
                && &links.remove(row) == id
                && (id.is_none() || *source),
            "Row identity mismatch"
        );
    }
    ensure!(!decisions.is_empty() && links.is_empty(), "Missing rows");
    println!(
        "{} consecutive Slate rows, {n} matched IDs, no broken links",
        decisions.len()
    );
    db.close().await?;
    Ok(())
}
