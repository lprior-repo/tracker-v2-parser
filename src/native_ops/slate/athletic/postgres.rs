use super::{Args, Hit, Index, state_code};
use anyhow::{Context, Result, ensure};
use futures::TryStreamExt;
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::time::Duration;

const RESULTS: &str = r"
SELECT DISTINCT ON (s.source_id,p.source_id,r.sport)
 s.source_id,s.name,s.state,p.source_id,p.name,r.sport,r.season,r.grade,r.event,r.raw_mark
FROM results r JOIN athlete_sources p ON p.id=r.athlete_source_id AND p.athlete_id=r.athlete_id
 JOIN schools s ON s.id=r.represented_school_id AND s.id=p.school_id
 JOIN athletes a ON a.id=p.athlete_id
WHERE s.source='athleticnet' AND p.source='athleticnet' AND r.source='athleticnet'
 AND NOT r.is_relay AND NOT a.needs_review AND s.state IS NOT NULL AND p.name IS NOT NULL
 AND p.graduation_year=$1 AND (a.graduation_year IS NULL OR a.graduation_year=$1)
 AND r.grade IN ('9','10','11','12') AND r.season BETWEEN $1-4 AND $1
 AND (r.season + CASE WHEN r.sport='xc' THEN 13 ELSE 12 END - CASE WHEN r.grade IN ('9','10','11','12') THEN r.grade::int END)=$1
 AND r.normalized_numeric IS NOT NULL AND (p.state IS NULL OR p.state=s.state)
ORDER BY s.source_id,p.source_id,r.sport,r.season DESC,r.source_result_key";

type Entry = (
    String,
    String,
    String,
    String,
    String,
    String,
    i32,
    String,
    String,
    String,
);

pub(super) async fn load(args: &Args, idx: &mut Index) -> Result<()> {
    let Some(socket) = &args.pg_socket else {
        return Ok(());
    };
    ensure!(
        socket.is_absolute() && socket.is_dir(),
        "Expected a local PostgreSQL socket directory"
    );
    let db = args
        .pg_database
        .as_deref()
        .context("Missing local database name")?;
    let options = PgConnectOptions::new_without_pgpass()
        .socket(socket)
        .port(args.pg_port)
        .database(db)
        .options([
            ("default_transaction_read_only", "on"),
            ("statement_timeout", "120000"),
        ]);
    let mut conn = tokio::time::timeout(
        Duration::from_secs(10),
        PgConnection::connect_with(&options),
    )
    .await??;
    let outcome = tokio::time::timeout(
        Duration::from_secs(150),
        read(&mut conn, idx, args.graduation_year),
    )
    .await;
    conn.close().await?;
    outcome?
}

async fn read(conn: &mut PgConnection, idx: &mut Index, year: i32) -> Result<()> {
    sqlx::query_as::<_,Entry>(RESULTS).bind(year).fetch(conn)
        .try_fold(idx,|index,(team,school,state,athlete,name,sport,season,grade,event,mark)|async move{
            if let Some(st)=state_code(&state){
                let xc=sport=="xc";
                let slug=if xc{"cross-country"}else{"track-and-field"};
                let url=format!("https://www.athletic.net/athlete/{athlete}/{slug}");
                index.add(&name,st,Hit{athlete,team,school,xc,url,detail:format!("{season} {sport}, grade {grade}, {event} {mark}")});
            }
            Ok(index)
        }).await?;
    Ok(())
}
