use super::{Args, Index, Row, inventory};
use anyhow::{Context as _, Result, ensure};
use restate_sdk::prelude::*;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Connection, PgConnection, postgres::PgConnectOptions};
use std::{collections::BTreeMap, net::Ipv4Addr, str::FromStr, time::Duration};
use tokio::net::TcpListener;

struct SlateInventory {
    args: Args,
}

#[restate_sdk::service(
    inactivity_timeout = "15m",
    abort_timeout = "2m",
    idempotency_retention = "30 days",
    invocation_retry_policy(max_attempts = 1, on_max_attempts = "pause")
)]
impl SlateInventory {
    #[handler]
    async fn public_page(
        &self,
        ctx: Context<'_>,
        Json(input): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        if input != "one-public-page" {
            return Err(TerminalError::new("Expected explicit public page request").into());
        }
        let captures = self.args.captures.clone();
        ctx.run(move || {
            let path = captures.clone();
            async move {
                super::browser::public::step(&path)
                    .await
                    .map(Json)
                    .map_err(|e| HandlerError::from(TerminalError::new(format!("{e:#}"))))
            }
        })
        .name("one-serial-public-request")
        .retry_policy(RunRetryPolicy::new().max_attempts(1))
        .await
        .map_err(HandlerError::from)
    }

    #[handler]
    async fn reconcile(
        &self,
        ctx: Context<'_>,
        Json(input): Json<String>,
    ) -> HandlerResult<Json<Value>> {
        if input != "local-checkpoints" {
            return Err(TerminalError::new("Unknown input").into());
        }
        let args = self.args.clone();
        let result = ctx
            .run(move || {
                let a = args.clone();
                async move {
                    let handle = tokio::runtime::Handle::current();
                    let outcome =
                        tokio::task::spawn_blocking(move || handle.block_on(super::execute(&a)))
                            .await;
                    match outcome {
                        Ok(Ok(v)) => Ok(Json(v)),
                        Ok(Err(e)) => Err(HandlerError::from(TerminalError::new(format!("{e:#}")))),
                        Err(_) => Err(HandlerError::from(TerminalError::new(
                            "Local worker interrupted",
                        ))),
                    }
                }
            })
            .name("compare-checkpoints-verify-excel-and-store-local-postgres")
            .retry_policy(RunRetryPolicy::new().max_attempts(1))
            .await?;
        Ok(result)
    }
}

pub(super) async fn serve(args: &Args, port: u16) -> Result<()> {
    let env = args
        .project_env
        .as_ref()
        .context("Project environment required")?;
    dotenvy::from_path(env)
        .map_err(|_| anyhow::anyhow!("Local project environment unavailable"))?;
    let mut db = connect().await?;
    let source_count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM public.athlete_sources WHERE source='athleticnet'",
    )
    .fetch_one(&mut db)
    .await?;
    eprintln!("Existing public Athletic.net source records {source_count}");
    db.close().await?;
    let endpoint = Endpoint::builder()
        .bind(SlateInventory { args: args.clone() })
        .build();
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
    let mut terminate = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?;
    let mut interrupt = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())?;
    eprintln!(
        "Local SlateInventory endpoint ready on {}",
        listener.local_addr()?
    );
    HttpServer::new(endpoint)
        .serve_with_cancel(listener, async move {
            tokio::select! {_=terminate.recv()=>{},_=interrupt.recv()=>{}}
        })
        .await;
    Ok(())
}
pub(super) async fn connect() -> Result<PgConnection> {
    let opts = PgConnectOptions::from_str(&std::env::var("DATABASE_URL")?)
        .map_err(|_| anyhow::anyhow!("Invalid local database configuration"))?
        .options([("lock_timeout", "5000"), ("statement_timeout", "240000")]);
    ensure!(
        opts.get_socket().is_some() || matches!(opts.get_host(), "localhost" | "127.0.0.1" | "::1"),
        "Local PostgreSQL only"
    );
    Ok(tokio::time::timeout(Duration::from_secs(15), PgConnection::connect_with(&opts)).await??)
}
const SCHEMA: &str = r"
CREATE SCHEMA IF NOT EXISTS slate_athletic;
CREATE TABLE IF NOT EXISTS slate_athletic.runs (
 run_id text PRIMARY KEY, slate_sha256 text NOT NULL, inventory_sha256 text NOT NULL,
 results_sha256 text NOT NULL, graduation_year integer NOT NULL, recorded_at timestamptz NOT NULL DEFAULT now()
);
CREATE TABLE IF NOT EXISTS slate_athletic.profiles (
 run_id text REFERENCES slate_athletic.runs, athlete_id text, published_name text, school text,state text,team_id text,
 class_evidence text,flags text,slate_row integer,outdoor text,outdoor_url text,indoor text,indoor_url text,xc text,xc_url text,
 track_profile text,xc_profile text,PRIMARY KEY(run_id,athlete_id),UNIQUE(run_id,slate_row)
);
CREATE TABLE IF NOT EXISTS slate_athletic.decisions (
 run_id text REFERENCES slate_athletic.runs,source_row integer,status text NOT NULL,athlete_id text,reason text,
 track_evidence text,xc_evidence text,PRIMARY KEY(run_id,source_row),
 FOREIGN KEY(run_id,athlete_id) REFERENCES slate_athletic.profiles(run_id,athlete_id),
 CHECK((status='matched')=(athlete_id IS NOT NULL))
);
CREATE TABLE IF NOT EXISTS slate_athletic.season_discovery (
 discipline text,season integer,division integer,sex text,status text NOT NULL DEFAULT 'needs_event_directory',
 PRIMARY KEY(discipline,season,division,sex)
);
CREATE TABLE IF NOT EXISTS slate_athletic.marks (
 run_id text REFERENCES slate_athletic.runs,athlete_id text,state text,sport text,season integer,division text,event text,mark text,url text,result_url text
);
CREATE TABLE IF NOT EXISTS slate_athletic.pages (
 run_id text REFERENCES slate_athletic.runs,url text,discipline text,season integer,kind text,PRIMARY KEY(run_id,url)
)";
async fn copy(
    db: &mut PgConnection,
    sql: &str,
    data: impl Iterator<Item = Vec<String>>,
    expected: usize,
) -> Result<()> {
    let mut stream = db.copy_in_raw(sql).await?;
    let mut buffer = Vec::new();
    for line in data {
        let mut writer = csv::WriterBuilder::new()
            .has_headers(false)
            .from_writer(&mut buffer);
        writer.write_record(line)?;
        writer.flush()?;
        drop(writer);
        if buffer.len() >= 1_000_000 {
            stream.send(buffer.as_slice()).await?;
            buffer.clear();
        }
    }
    if !buffer.is_empty() {
        stream.send(buffer.as_slice()).await?;
    }
    let count = stream.finish().await?;
    ensure!(
        usize::try_from(count)? == expected,
        "PostgreSQL COPY count mismatch"
    );
    eprintln!("Stored {count} rows");
    Ok(())
}

fn decision(run: &str, r: &Row) -> Vec<String> {
    let [
        row,
        _,
        _,
        _,
        status,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        why,
        _,
        _,
        _,
        _,
        _,
        _,
        _,
        tf,
        _,
        xc,
        ..,
    ] = r;
    let aid = if status == "matched" {
        inventory::profile(r).map_or("", |id| id)
    } else {
        ""
    };
    vec![
        run.to_owned(),
        row.clone(),
        status.clone(),
        aid.into(),
        why.clone(),
        tf.clone(),
        xc.clone(),
    ]
}
pub(super) async fn store(args: &Args, idx: &Index, rows: &[Row], digest: &str) -> Result<Value> {
    let inv = args
        .inventory
        .as_ref()
        .context("Inventory output required")?;
    let hash = |p: &std::path::Path| -> Result<String> {
        Ok(format!("{:x}", Sha256::digest(std::fs::read(p)?)))
    };
    let a = hash(inv)?;
    let b = hash(&args.output)?;
    let run = format!("{:x}", Sha256::digest(format!("{a}{b}")));
    let c = &idx.inventory;
    let links = rows
        .iter()
        .filter(|r| r.get(4).is_some_and(|s| s == "matched"))
        .filter_map(|r| Some((inventory::profile(r)?, r.first()?)))
        .collect::<BTreeMap<_, _>>();
    let mut db = connect().await?;
    let mut tx = db.begin().await?;
    sqlx::raw_sql(SCHEMA).execute(&mut *tx).await?;
    sqlx::query("INSERT INTO slate_athletic.season_discovery(discipline,season,division,sex) SELECT sport,season,division,sex FROM jsonb_to_recordset($1::jsonb) AS d(sport text,season int,division int) CROSS JOIN (VALUES ('Boys'),('Girls')) AS s(sex) ON CONFLICT DO NOTHING")
        .bind(super::evidence::DIVISIONS).execute(&mut *tx).await?;
    let added=sqlx::query("INSERT INTO slate_athletic.runs(run_id,slate_sha256,inventory_sha256,results_sha256,graduation_year) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING").bind(&run).bind(digest).bind(&a).bind(&b).bind(args.graduation_year).execute(&mut *tx).await?;
    if added.rows_affected() == 1 {
        copy(
            &mut tx,
            "COPY slate_athletic.profiles FROM STDIN WITH (FORMAT CSV)",
            c.people.iter().map(|(id, p)| {
                let mut line = inventory::line(
                    id,
                    p,
                    c.classes.get(id),
                    args.graduation_year,
                    links.get(id.as_str()).copied(),
                );
                line.insert(0, run.clone());
                line
            }),
            c.people.len(),
        )
        .await?;
        copy(
            &mut tx,
            "COPY slate_athletic.decisions FROM STDIN WITH (FORMAT CSV)",
            rows.iter().map(|r| decision(&run, r)),
            rows.len(),
        )
        .await?;
        copy_evidence(&mut tx, idx, &run).await?;
    }
    let (profiles,decisions,matched,pages):(i64,i64,i64,i64)=sqlx::query_as("SELECT (SELECT count(*) FROM slate_athletic.profiles WHERE run_id=$1),(SELECT count(*) FROM slate_athletic.decisions WHERE run_id=$1),(SELECT count(*) FROM slate_athletic.decisions d JOIN slate_athletic.profiles p USING(run_id,athlete_id) WHERE run_id=$1 AND d.status='matched' AND p.slate_row=d.source_row AND p.class_evidence=$2),(SELECT count(*) FROM slate_athletic.pages WHERE run_id=$1)").bind(&run).bind(args.graduation_year.to_string()).fetch_one(&mut *tx).await?;
    ensure!(
        usize::try_from(profiles)? == c.people.len()
            && usize::try_from(decisions)? == rows.len()
            && usize::try_from(matched)? == links.len()
            && usize::try_from(pages)? == c.pages.len(),
        "Database verification mismatch"
    );
    let totals:Vec<(String,i64)>=sqlx::query_as("SELECT status,count(*) FROM slate_athletic.decisions WHERE run_id=$1 GROUP BY status ORDER BY status").bind(&run).fetch_all(&mut *tx).await?;
    let marks: i64 =
        sqlx::query_scalar("SELECT count(*) FROM slate_athletic.marks WHERE run_id=$1")
            .bind(&run)
            .fetch_one(&mut *tx)
            .await?;
    ensure!(
        usize::try_from(marks)? == idx.evidence.marks.len(),
        "Mark count mismatch"
    );
    let discovery: i64 = sqlx::query_scalar("SELECT count(*) FROM slate_athletic.season_discovery")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    db.close().await?;
    Ok(
        json!({"marks":marks,"discovery":discovery,"run_id":run,"profiles":profiles,"slate":decisions,"matched":matched,"statuses":totals,"pages":pages,"inventory_sha256":a,"results_sha256":b,"source_sha256":digest}),
    )
}

async fn copy_evidence(db: &mut PgConnection, idx: &Index, run: &str) -> Result<()> {
    let c = &idx.inventory;
    copy(
        db,
        "COPY slate_athletic.marks FROM STDIN WITH (FORMAT CSV)",
        idx.evidence.marks.values().map(|r| {
            std::iter::once(run.to_owned())
                .chain(r.iter().cloned())
                .collect()
        }),
        idx.evidence.marks.len(),
    )
    .await?;
    copy(
        db,
        "COPY slate_athletic.pages FROM STDIN WITH (FORMAT CSV)",
        c.pages.iter().map(|(url, (sport, season, kind))| {
            vec![
                run.to_owned(),
                url.clone(),
                sport.clone(),
                season.to_string(),
                kind.clone(),
            ]
        }),
        c.pages.len(),
    )
    .await?;
    Ok(())
}
