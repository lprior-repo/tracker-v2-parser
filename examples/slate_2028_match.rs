use anyhow::{Context, Result, ensure};
use calamine::{Data, Reader, open_workbook_auto};
use clap::{Parser, Subcommand};
use futures::stream::{self, StreamExt};
use rust_xlsxwriter::{Color, Format, Workbook};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::Row;
use sqlx::postgres::{PgConnectOptions, PgPoolOptions};
use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

#[derive(Parser, Debug)]
struct Cli {
    #[arg(long, default_value = ".env.athletic")]
    project_env: PathBuf,
    #[arg(
        long,
        default_value = "/home/lewis/Downloads/2028 Slate Members (Admission Inquiries) 20261201-153409.xlsx"
    )]
    input_xlsx: PathBuf,
    #[arg(
        long,
        default_value = "/home/lewis/Downloads/2028 Slate - Track and Field Matches.xlsx"
    )]
    output_xlsx: PathBuf,
    #[command(subcommand)]
    cmd: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    Ingest,
    Candidates,
    Adjudicate {
        #[arg(long, default_value_t = 10)]
        batch_size: usize,
        #[arg(long, default_value_t = 4)]
        slots_per_gpu: usize,
    },
    Export,
    All {
        #[arg(long, default_value_t = 10)]
        batch_size: usize,
        #[arg(long, default_value_t = 4)]
        slots_per_gpu: usize,
    },
}

#[derive(Clone, Debug, Serialize)]
struct InquiryPromptItem {
    row_id: i32,
    slate_name: String,
    slate_email: String,
    slate_school: String,
    slate_city: String,
    slate_state: String,
    slate_sport: String,
    candidates: Vec<CandidatePromptItem>,
}

#[derive(Clone, Debug, Serialize)]
struct CandidatePromptItem {
    athlete_id: i64,
    name: String,
    school: String,
    city: String,
    state: String,
    grad_year: Option<i32>,
    sports: String,
    prs: String,
}

#[derive(Debug, Deserialize)]
struct LlmDecision {
    row_id: i32,
    decision: String,
    athlete_id: Option<i64>,
    confidence: Option<f32>,
    reason: Option<String>,
}

struct GpuEndpoint {
    label: &'static str,
    url: &'static str,
}

const GPU_ENDPOINTS: [GpuEndpoint; 2] = [
    GpuEndpoint {
        label: "llm_5090",
        url: "http://127.0.0.1:11000/v1/chat/completions",
    },
    GpuEndpoint {
        label: "llm_3090",
        url: "http://127.0.0.1:11001/v1/chat/completions",
    },
];

const SYSTEM_PROMPT: &str = "You are an expert high school Track & Field / Cross Country recruiting data matcher for the Class of 2028. \
For each Slate admission inquiry, decide if any Athletic.net candidate is the SAME person. \
Rules: \
- Return 'full_match' when the person is clearly the same student: matching name (including common nicknames like Sam/Samuel, Matt/Matthew, Will/William, Nick/Nicholas, Liz/Elizabeth, Katie/Katherine, Zach/Zachary, hyphenated or middle-name variants) AND matching school (including abbreviations, 'HS'/'High School', city-based school names, boarding/prep schools) OR matching city/state with a distinctive name + Class of 2028. \
- Also allow Class of 2027 or 2029 ONLY if name + school + state are an unmistakable match (grade entry typo). \
- Return 'possible_match' if name matches and school/state is plausible or missing, or two candidates could fit, and a human should verify. \
- Return 'no_match' (with athlete_id: null) if candidates are clearly different people (different state AND different school, or clearly wrong person). \
Respond ONLY with a valid JSON array of objects, no markdown fences or commentary: \
[{\"row_id\": 123, \"decision\": \"full_match\"|\"possible_match\"|\"no_match\", \"athlete_id\": 12345|null, \"confidence\": 0.95, \"reason\": \"concise 1-line reason\"}]";

fn cell_to_string(cell: Option<&Data>) -> String {
    match cell {
        Some(Data::String(s)) => s.trim().to_owned(),
        Some(Data::Int(v)) => v.to_string(),
        Some(Data::Float(v)) => {
            if (v.fract()).abs() < f64::EPSILON {
                format!("{v:.0}")
            } else {
                v.to_string()
            }
        }
        Some(Data::Bool(b)) => b.to_string(),
        Some(Data::DateTime(dt)) => dt.to_string(),
        Some(Data::DateTimeIso(s)) | Some(Data::DurationIso(s)) => s.trim().to_owned(),
        _ => String::new(),
    }
}

async fn connect_pool(project_env: &PathBuf) -> Result<sqlx::PgPool> {
    dotenvy::from_path(project_env)
        .with_context(|| format!("Loading {}", project_env.display()))?;
    let raw_url = std::env::var("DATABASE_URL").context("DATABASE_URL not set")?;
    let opts = PgConnectOptions::from_str(&raw_url)
        .map_err(|_| anyhow::anyhow!("Invalid DATABASE_URL"))?
        .options([("statement_timeout", "600000")]);
    PgPoolOptions::new()
        .max_connections(16)
        .acquire_timeout(Duration::from_secs(30))
        .connect_with(opts)
        .await
        .context("Connecting to PostgreSQL")
}

async fn run_ingest(pool: &sqlx::PgPool, input_xlsx: &PathBuf) -> Result<()> {
    let start = Instant::now();
    eprintln!("Opening {} ...", input_xlsx.display());
    let mut wb = open_workbook_auto(input_xlsx)
        .with_context(|| format!("Opening {}", input_xlsx.display()))?;
    let sheet_name = wb
        .sheet_names()
        .first()
        .cloned()
        .context("Workbook has no sheets")?;
    let range = wb
        .worksheet_range(&sheet_name)
        .with_context(|| format!("Reading sheet {sheet_name}"))?;
    let mut rows_iter = range.rows();
    let header_row = rows_iter.next().context("Sheet is empty")?;
    let headers: Vec<String> = header_row.iter().map(|c| cell_to_string(Some(c))).collect();
    eprintln!("Sheet '{sheet_name}' headers: {headers:?}");

    sqlx::query("TRUNCATE athletic_data.slate_2028_inquiries")
        .execute(pool)
        .await?;

    let mut total = 0usize;
    let mut batch_ids: Vec<i32> = Vec::with_capacity(2000);
    let mut b_first: Vec<String> = Vec::with_capacity(2000);
    let mut b_last: Vec<String> = Vec::with_capacity(2000);
    let mut b_email: Vec<String> = Vec::with_capacity(2000);
    let mut b_street: Vec<String> = Vec::with_capacity(2000);
    let mut b_city: Vec<String> = Vec::with_capacity(2000);
    let mut b_region: Vec<String> = Vec::with_capacity(2000);
    let mut b_postal: Vec<String> = Vec::with_capacity(2000);
    let mut b_screated: Vec<String> = Vec::with_capacity(2000);
    let mut b_ssport: Vec<String> = Vec::with_capacity(2000);
    let mut b_srating: Vec<String> = Vec::with_capacity(2000);
    let mut b_odate: Vec<String> = Vec::with_capacity(2000);
    let mut b_osrc: Vec<String> = Vec::with_capacity(2000);
    let mut b_school: Vec<String> = Vec::with_capacity(2000);

    for (idx, row) in rows_iter.enumerate() {
        let row_id = i32::try_from(idx + 2).context("Row id overflow")?;
        batch_ids.push(row_id);
        b_first.push(cell_to_string(row.first()));
        b_last.push(cell_to_string(row.get(1)));
        b_email.push(cell_to_string(row.get(2)));
        b_street.push(cell_to_string(row.get(3)));
        b_city.push(cell_to_string(row.get(4)));
        b_region.push(cell_to_string(row.get(5)));
        b_postal.push(cell_to_string(row.get(6)));
        b_screated.push(cell_to_string(row.get(7)));
        b_ssport.push(cell_to_string(row.get(8)));
        b_srating.push(cell_to_string(row.get(9)));
        b_odate.push(cell_to_string(row.get(10)));
        b_osrc.push(cell_to_string(row.get(11)));
        b_school.push(cell_to_string(row.get(12)));

        if batch_ids.len() >= 2000 {
            flush_inquiries(
                pool,
                &batch_ids,
                &b_first,
                &b_last,
                &b_email,
                &b_street,
                &b_city,
                &b_region,
                &b_postal,
                &b_screated,
                &b_ssport,
                &b_srating,
                &b_odate,
                &b_osrc,
                &b_school,
            )
            .await?;
            total += batch_ids.len();
            batch_ids.clear();
            b_first.clear();
            b_last.clear();
            b_email.clear();
            b_street.clear();
            b_city.clear();
            b_region.clear();
            b_postal.clear();
            b_screated.clear();
            b_ssport.clear();
            b_srating.clear();
            b_odate.clear();
            b_osrc.clear();
            b_school.clear();
        }
    }
    if !batch_ids.is_empty() {
        flush_inquiries(
            pool,
            &batch_ids,
            &b_first,
            &b_last,
            &b_email,
            &b_street,
            &b_city,
            &b_region,
            &b_postal,
            &b_screated,
            &b_ssport,
            &b_srating,
            &b_odate,
            &b_osrc,
            &b_school,
        )
        .await?;
        total += batch_ids.len();
    }
    sqlx::query("ANALYZE athletic_data.slate_2028_inquiries")
        .execute(pool)
        .await?;
    eprintln!(
        "Ingested {total} Slate inquiries in {:.1}s",
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn flush_inquiries(
    pool: &sqlx::PgPool,
    ids: &[i32],
    firsts: &[String],
    lasts: &[String],
    emails: &[String],
    streets: &[String],
    cities: &[String],
    regions: &[String],
    postals: &[String],
    screated: &[String],
    ssport: &[String],
    srating: &[String],
    odate: &[String],
    osrc: &[String],
    schools: &[String],
) -> Result<()> {
    sqlx::query(
        "INSERT INTO athletic_data.slate_2028_inquiries (
            source_row_id, person_first, person_last, person_email, street, city, region, postal,
            sports_created_date, sports_sport, sports_rating, origin_source_date, origin_source, school_name,
            norm_first, norm_last, norm_full_name, norm_school, state_code
        )
        SELECT
            t.id, nullif(t.f, ''), nullif(t.l, ''), nullif(t.em, ''), nullif(t.st, ''), nullif(t.ct, ''),
            nullif(t.rg, ''), nullif(t.po, ''), nullif(t.sc, ''), nullif(t.ss, ''), nullif(t.sr, ''),
            nullif(t.od, ''), nullif(t.os, ''), nullif(t.sch, ''),
            athletic_data.norm_person_name(t.f),
            athletic_data.norm_person_name(t.l),
            athletic_data.norm_person_name(trim(t.f || ' ' || t.l)),
            athletic_data.norm_school_name(t.sch),
            athletic_data.us_state_code(t.rg)
        FROM unnest(
            $1::int4[], $2::text[], $3::text[], $4::text[], $5::text[], $6::text[], $7::text[],
            $8::text[], $9::text[], $10::text[], $11::text[], $12::text[], $13::text[], $14::text[]
        ) AS t(id, f, l, em, st, ct, rg, po, sc, ss, sr, od, os, sch)",
    )
    .bind(ids)
    .bind(firsts)
    .bind(lasts)
    .bind(emails)
    .bind(streets)
    .bind(cities)
    .bind(regions)
    .bind(postals)
    .bind(screated)
    .bind(ssport)
    .bind(srating)
    .bind(odate)
    .bind(osrc)
    .bind(schools)
    .execute(pool)
    .await
    .context("Flushing Slate inquiry batch")?;
    Ok(())
}

async fn run_candidates(pool: &sqlx::PgPool) -> Result<()> {
    let start = Instant::now();
    loop {
        let row = sqlx::query(
            "SELECT pages_synced, performances_upserted FROM athletic_data.sync_all(25000)",
        )
        .fetch_one(pool)
        .await?;
        let synced: i32 = row.try_get("pages_synced")?;
        let perfs: i32 = row.try_get("performances_upserted")?;
        eprintln!("sync_all: pages_synced={synced} performances_upserted={perfs}");
        if synced == 0 {
            break;
        }
    }
    eprintln!("Building 2028 Slate candidates + auto-confirmed exact matches...");
    let row = sqlx::query(
        "SELECT inquiries_total, candidates_total, auto_confirmed, needs_llm \
         FROM athletic_data.build_slate_2028_candidates()",
    )
    .fetch_one(pool)
    .await?;
    let inq: i64 = row.try_get("inquiries_total")?;
    let cand: i64 = row.try_get("candidates_total")?;
    let auto: i64 = row.try_get("auto_confirmed")?;
    let llm: i64 = row.try_get("needs_llm")?;
    eprintln!(
        "Candidates ready in {:.1}s: inquiries={inq}, candidate_pairs={cand}, auto_confirmed={auto}, needs_llm={llm}",
        start.elapsed().as_secs_f64()
    );
    Ok(())
}

fn extract_json_array(raw: &str) -> Result<Vec<LlmDecision>> {
    let trimmed = raw.trim();
    let stripped = trimmed
        .strip_prefix("```json")
        .or_else(|| trimmed.strip_prefix("```"))
        .unwrap_or(trimmed);
    let stripped = stripped.strip_suffix("```").unwrap_or(stripped).trim();
    let start = stripped.find('[').context("No JSON array start '['")?;
    let end = stripped.rfind(']').context("No JSON array end ']'")?;
    ensure!(end >= start, "Invalid JSON array bounds");
    let slice = &stripped[start..=end];
    serde_json::from_str::<Vec<LlmDecision>>(slice).context("Parsing LLM JSON array")
}

async fn call_gpu_batch(
    client: &reqwest::Client,
    endpoint: &GpuEndpoint,
    items: &[InquiryPromptItem],
) -> Result<Vec<LlmDecision>> {
    let user_payload = serde_json::to_string(items)?;
    let body = json!({
        "model": "qwen4-35b-a3b",
        "messages": [
            {"role": "system", "content": SYSTEM_PROMPT},
            {"role": "user", "content": user_payload}
        ],
        "temperature": 0.0,
        "max_tokens": 2048,
        "chat_template_kwargs": {"enable_thinking": false}
    });
    let resp = client
        .post(endpoint.url)
        .json(&body)
        .send()
        .await
        .with_context(|| format!("POST {}", endpoint.url))?
        .error_for_status()
        .with_context(|| format!("HTTP error from {}", endpoint.label))?;
    let payload: serde_json::Value = resp.json().await?;
    let content = payload
        .get("choices")
        .and_then(|c| c.as_array())
        .and_then(|arr| arr.first())
        .and_then(|first| first.get("message"))
        .and_then(|msg| msg.get("content"))
        .and_then(|v| v.as_str())
        .context("Missing assistant content")?;
    extract_json_array(content)
}

async fn run_adjudicate(
    pool: &sqlx::PgPool,
    batch_size: usize,
    slots_per_gpu: usize,
) -> Result<()> {
    let start = Instant::now();
    let rows = sqlx::query(
        "SELECT
            c.source_row_id,
            coalesce(trim(coalesce(i.person_first, '') || ' ' || coalesce(i.person_last, '')), '') AS slate_name,
            coalesce(i.person_email, '') AS slate_email,
            coalesce(i.school_name, '') AS slate_school,
            coalesce(i.city, '') AS slate_city,
            coalesce(i.state_code, i.region, '') AS slate_state,
            coalesce(i.sports_sport, '') AS slate_sport,
            c.athlete_id,
            coalesce(c.athlete_name, '') AS ath_name,
            coalesce(c.team_name, '') AS ath_school,
            coalesce(c.team_city, '') AS ath_city,
            coalesce(c.team_state, '') AS ath_state,
            c.grad_year,
            coalesce(c.sports, '') AS sports,
            left(coalesce(c.sample_prs, ''), 180) AS prs
         FROM athletic_data.slate_2028_candidates c
         JOIN athletic_data.slate_2028_inquiries i ON i.source_row_id = c.source_row_id
         LEFT JOIN athletic_data.slate_2028_matches m ON m.source_row_id = c.source_row_id
         WHERE m.source_row_id IS NULL
         ORDER BY c.source_row_id, c.candidate_rank",
    )
    .fetch_all(pool)
    .await?;

    let mut grouped: BTreeMap<i32, InquiryPromptItem> = BTreeMap::new();
    for r in rows {
        let row_id: i32 = r.try_get("source_row_id")?;
        let cand = CandidatePromptItem {
            athlete_id: r.try_get("athlete_id")?,
            name: r.try_get("ath_name")?,
            school: r.try_get("ath_school")?,
            city: r.try_get("ath_city")?,
            state: r.try_get("ath_state")?,
            grad_year: r.try_get("grad_year")?,
            sports: r.try_get("sports")?,
            prs: r.try_get("prs")?,
        };
        grouped
            .entry(row_id)
            .or_insert_with(|| InquiryPromptItem {
                row_id,
                slate_name: r.try_get("slate_name").unwrap_or_default(),
                slate_email: r.try_get("slate_email").unwrap_or_default(),
                slate_school: r.try_get("slate_school").unwrap_or_default(),
                slate_city: r.try_get("slate_city").unwrap_or_default(),
                slate_state: r.try_get("slate_state").unwrap_or_default(),
                slate_sport: r.try_get("slate_sport").unwrap_or_default(),
                candidates: Vec::new(),
            })
            .candidates
            .push(cand);
    }

    let items: Vec<InquiryPromptItem> = grouped.into_values().collect();
    let total_items = items.len();
    if total_items == 0 {
        eprintln!("No pending inquiries need LLM adjudication.");
        return Ok(());
    }
    let batches: Vec<(usize, Vec<InquiryPromptItem>)> = items
        .chunks(batch_size.max(1))
        .enumerate()
        .map(|(i, chunk)| (i, chunk.to_vec()))
        .collect();
    let total_batches = batches.len();
    let concurrency = slots_per_gpu.max(1) * GPU_ENDPOINTS.len();
    eprintln!(
        "Adjudicating {total_items} inquiries in {total_batches} batches across RTX 5090 + RTX 3090 (concurrency={concurrency})..."
    );

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let done_batches = Arc::new(AtomicUsize::new(0));
    let done_rows = Arc::new(AtomicUsize::new(0));
    let full_matches = Arc::new(AtomicUsize::new(0));
    let possible_matches = Arc::new(AtomicUsize::new(0));
    let errors = Arc::new(AtomicUsize::new(0));

    stream::iter(batches)
        .for_each_concurrent(concurrency, |(batch_idx, batch)| {
            let client = client.clone();
            let pool = pool.clone();
            let done_batches = Arc::clone(&done_batches);
            let done_rows = Arc::clone(&done_rows);
            let full_matches = Arc::clone(&full_matches);
            let possible_matches = Arc::clone(&possible_matches);
            let errors = Arc::clone(&errors);
            async move {
                let primary = &GPU_ENDPOINTS[batch_idx % GPU_ENDPOINTS.len()];
                let fallback = &GPU_ENDPOINTS[(batch_idx + 1) % GPU_ENDPOINTS.len()];
                let (method, decisions) = match call_gpu_batch(&client, primary, &batch).await {
                    Ok(d) => (primary.label, d),
                    Err(err1) => match call_gpu_batch(&client, fallback, &batch).await {
                        Ok(d) => (fallback.label, d),
                        Err(err2) => {
                            eprintln!(
                                "Batch {batch_idx} failed on both GPUs ({err1:#} | {err2:#})"
                            );
                            errors.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                    },
                };

                let valid_map: HashMap<i32, Vec<i64>> = batch
                    .iter()
                    .map(|it| {
                        (
                            it.row_id,
                            it.candidates.iter().map(|c| c.athlete_id).collect(),
                        )
                    })
                    .collect();

                for d in decisions {
                    let Some(valid_ids) = valid_map.get(&d.row_id) else {
                        continue;
                    };
                    let (status, ath_id) = match d.decision.as_str() {
                        "full_match" => match d.athlete_id {
                            Some(id) if valid_ids.contains(&id) => {
                                full_matches.fetch_add(1, Ordering::Relaxed);
                                ("full_match", Some(id))
                            }
                            _ => ("no_match", None),
                        },
                        "possible_match" => match d.athlete_id {
                            Some(id) if valid_ids.contains(&id) => {
                                possible_matches.fetch_add(1, Ordering::Relaxed);
                                ("possible_match", Some(id))
                            }
                            _ => ("no_match", None),
                        },
                        _ => ("no_match", None),
                    };
                    let conf = d.confidence.unwrap_or(0.5).clamp(0.0, 1.0);
                    let reason = d.reason.unwrap_or_default();
                    let res = sqlx::query(
                        "INSERT INTO athletic_data.slate_2028_matches \
                         (source_row_id, match_status, match_method, athlete_id, confidence, reason) \
                         VALUES ($1, $2, $3, $4, $5, $6) \
                         ON CONFLICT (source_row_id) DO UPDATE SET \
                           match_status = EXCLUDED.match_status, \
                           match_method = EXCLUDED.match_method, \
                           athlete_id = EXCLUDED.athlete_id, \
                           confidence = EXCLUDED.confidence, \
                           reason = EXCLUDED.reason, \
                           adjudicated_at = now()",
                    )
                    .bind(d.row_id)
                    .bind(status)
                    .bind(method)
                    .bind(ath_id)
                    .bind(conf)
                    .bind(reason)
                    .execute(&pool)
                    .await;
                    if res.is_ok() {
                        done_rows.fetch_add(1, Ordering::Relaxed);
                    }
                }
                let finished = done_batches.fetch_add(1, Ordering::Relaxed) + 1;
                if finished % 25 == 0 || finished == total_batches {
                    let elapsed = start.elapsed().as_secs_f64().max(0.1);
                    let rows_so_far = done_rows.load(Ordering::Relaxed);
                    eprintln!(
                        "LLM progress: {finished}/{total_batches} batches | {rows_so_far}/{total_items} rows ({:.1} rows/s) | +{} full | +{} possible | {} errors",
                        rows_so_far as f64 / elapsed,
                        full_matches.load(Ordering::Relaxed),
                        possible_matches.load(Ordering::Relaxed),
                        errors.load(Ordering::Relaxed),
                    );
                }
            }
        })
        .await;

    eprintln!(
        "LLM adjudication finished in {:.1}s: rows={} full={} possible={} errors={}",
        start.elapsed().as_secs_f64(),
        done_rows.load(Ordering::Relaxed),
        full_matches.load(Ordering::Relaxed),
        possible_matches.load(Ordering::Relaxed),
        errors.load(Ordering::Relaxed),
    );
    Ok(())
}

async fn run_export(pool: &sqlx::PgPool, output_xlsx: &PathBuf) -> Result<()> {
    let start = Instant::now();
    eprintln!("Exporting {} ...", output_xlsx.display());

    let mut wb = Workbook::new();
    let header_fmt = Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0x1F4E78))
        .set_font_color(Color::White);
    let url_fmt = Format::new()
        .set_font_color(Color::Blue)
        .set_underline(rust_xlsxwriter::FormatUnderline::Single);

    let matched_rows = sqlx::query(
        "WITH ath_prs AS (
            SELECT
                p.athlete_id,
                count(*)::bigint AS total_marks,
                string_agg(DISTINCT upper(p.sport), ', ' ORDER BY upper(p.sport)) AS sports,
                string_agg(DISTINCT p.event_category, ', ' ORDER BY p.event_category) AS event_groups,
                (
                    SELECT string_agg(ev, ' | ' ORDER BY event_short)
                    FROM (
                        SELECT DISTINCT ON (p2.event_short)
                            p2.event_short,
                            coalesce(p2.event_short, p2.event_name, '') || ': ' || coalesce(p2.mark_display, '') AS ev
                        FROM athletic_data.performances p2
                        WHERE p2.athlete_id = p.athlete_id AND p2.sport = 'tfo' AND p2.mark_display IS NOT NULL
                        ORDER BY p2.event_short, p2.sort_int ASC NULLS LAST
                    ) x
                ) AS tfo_prs,
                (
                    SELECT string_agg(ev, ' | ' ORDER BY event_short)
                    FROM (
                        SELECT DISTINCT ON (p2.event_short)
                            p2.event_short,
                            coalesce(p2.event_short, p2.event_name, '') || ': ' || coalesce(p2.mark_display, '') AS ev
                        FROM athletic_data.performances p2
                        WHERE p2.athlete_id = p.athlete_id AND p2.sport = 'tfi' AND p2.mark_display IS NOT NULL
                        ORDER BY p2.event_short, p2.sort_int ASC NULLS LAST
                    ) x
                ) AS tfi_prs,
                (
                    SELECT string_agg(ev, ' | ' ORDER BY event_short)
                    FROM (
                        SELECT DISTINCT ON (p2.event_short)
                            p2.event_short,
                            coalesce(p2.event_short, p2.event_name, '') || ': ' || coalesce(p2.mark_display, '') AS ev
                        FROM athletic_data.performances p2
                        WHERE p2.athlete_id = p.athlete_id AND p2.sport = 'xc' AND p2.mark_display IS NOT NULL
                        ORDER BY p2.event_short, p2.sort_int ASC NULLS LAST
                    ) x
                ) AS xc_prs
            FROM athletic_data.performances p
            WHERE p.athlete_id IN (
                SELECT DISTINCT athlete_id FROM athletic_data.slate_2028_matches
                WHERE match_status IN ('full_match', 'possible_match') AND athlete_id IS NOT NULL
            )
            GROUP BY p.athlete_id
        )
        SELECT
            m.match_status,
            m.match_method,
            m.confidence,
            coalesce(m.reason, '') AS reason,
            i.source_row_id,
            coalesce(i.person_first, '') AS person_first,
            coalesce(i.person_last, '') AS person_last,
            coalesce(i.person_email, '') AS person_email,
            coalesce(i.school_name, '') AS slate_school,
            coalesce(i.city, '') AS slate_city,
            coalesce(i.state_code, i.region, '') AS slate_state,
            coalesce(i.sports_sport, '') AS slate_sport,
            coalesce(i.sports_rating, '') AS slate_rating,
            m.athlete_id,
            coalesce(a.athlete_name, '') AS ath_name,
            coalesce(a.latest_team_name, t.team_name, '') AS ath_school,
            coalesce(a.state, t.state, '') AS ath_state,
            coalesce(a.grad_year, 0) AS grad_year,
            coalesce(ap.sports, '') AS sports,
            coalesce(ap.event_groups, '') AS event_groups,
            coalesce(ap.total_marks, 0) AS total_marks,
            coalesce(ap.tfo_prs, '') AS tfo_prs,
            coalesce(ap.tfi_prs, '') AS tfi_prs,
            coalesce(ap.xc_prs, '') AS xc_prs
        FROM athletic_data.slate_2028_matches m
        JOIN athletic_data.slate_2028_inquiries i ON i.source_row_id = m.source_row_id
        LEFT JOIN athletic_data.athletes a ON a.athlete_id = m.athlete_id
        LEFT JOIN athletic_data.teams t ON t.team_id = a.latest_team_id
        LEFT JOIN ath_prs ap ON ap.athlete_id = m.athlete_id
        WHERE m.match_status IN ('full_match', 'possible_match')
        ORDER BY
            (m.match_status = 'full_match') DESC,
            coalesce(i.state_code, i.region, ''),
            coalesce(i.school_name, ''),
            coalesce(i.person_last, ''),
            coalesce(i.person_first, '')",
    )
    .fetch_all(pool)
    .await?;

    let cols = [
        "Match Status",
        "Match Method",
        "Confidence",
        "Match Reason",
        "Slate Row",
        "First Name",
        "Last Name",
        "Email",
        "Slate School",
        "City",
        "State",
        "Slate Sport",
        "Slate Rating",
        "Athletic.net Name",
        "Athletic.net School",
        "Athletic.net State",
        "Grad Year",
        "Sports",
        "Event Groups",
        "Total Marks",
        "Outdoor Track PRs",
        "Indoor Track PRs",
        "Cross Country PRs",
        "Athletic.net Profile URL",
    ];

    let full_sheet = wb.add_worksheet().set_name("Full Matches")?;
    for (c, name) in cols.iter().enumerate() {
        full_sheet.write_string_with_format(0, u16::try_from(c)?, *name, &header_fmt)?;
    }
    full_sheet.set_freeze_panes(1, 0)?;

    let mut full_row_idx = 1u32;
    let mut poss_rows = Vec::new();
    for r in &matched_rows {
        let status: String = r.try_get("match_status")?;
        if status == "full_match" {
            write_match_row(full_sheet, full_row_idx, r, &url_fmt)?;
            full_row_idx += 1;
        } else {
            poss_rows.push(r);
        }
    }
    if full_row_idx > 1 {
        full_sheet.autofilter(0, 0, full_row_idx - 1, u16::try_from(cols.len() - 1)?)?;
    }

    let poss_sheet = wb.add_worksheet().set_name("Possible Matches")?;
    for (c, name) in cols.iter().enumerate() {
        poss_sheet.write_string_with_format(0, u16::try_from(c)?, *name, &header_fmt)?;
    }
    poss_sheet.set_freeze_panes(1, 0)?;
    let mut poss_row_idx = 1u32;
    for r in poss_rows {
        write_match_row(poss_sheet, poss_row_idx, r, &url_fmt)?;
        poss_row_idx += 1;
    }
    if poss_row_idx > 1 {
        poss_sheet.autofilter(0, 0, poss_row_idx - 1, u16::try_from(cols.len() - 1)?)?;
    }

    let pr_rows = sqlx::query(
        "SELECT DISTINCT ON (m.source_row_id, p.sport, p.event_short)
            m.match_status,
            coalesce(i.person_first, '') AS person_first,
            coalesce(i.person_last, '') AS person_last,
            coalesce(i.person_email, '') AS person_email,
            coalesce(i.school_name, '') AS slate_school,
            coalesce(i.state_code, i.region, '') AS slate_state,
            upper(p.sport) AS sport,
            coalesce(p.event_category, '') AS event_category,
            coalesce(p.event_short, '') AS event_short,
            coalesce(p.event_name, '') AS event_name,
            coalesce(p.mark_display, '') AS mark_display,
            coalesce(p.sort_int, 0) AS sort_int,
            coalesce(p.season_year, 0) AS season_year,
            coalesce(p.grade_label, '') AS grade_label,
            coalesce(to_char(p.result_date, 'YYYY-MM-DD'), '') AS result_date,
            coalesce(p.meet_name, '') AS meet_name,
            m.athlete_id
         FROM athletic_data.slate_2028_matches m
         JOIN athletic_data.slate_2028_inquiries i ON i.source_row_id = m.source_row_id
         JOIN athletic_data.performances p ON p.athlete_id = m.athlete_id
         WHERE m.match_status = 'full_match'
           AND p.mark_display IS NOT NULL
         ORDER BY m.source_row_id, p.sport, p.event_short, p.sort_int ASC NULLS LAST",
    )
    .fetch_all(pool)
    .await?;

    let pr_sheet = wb.add_worksheet().set_name("All Event PRs")?;
    let pr_cols = [
        "First Name",
        "Last Name",
        "Email",
        "Slate School",
        "State",
        "Sport",
        "Event Group",
        "Event",
        "Event Name",
        "Best Mark",
        "Sort Key (Best-First)",
        "Season Year",
        "Grade",
        "Date",
        "Meet",
        "Athletic.net Profile URL",
    ];
    for (c, name) in pr_cols.iter().enumerate() {
        pr_sheet.write_string_with_format(0, u16::try_from(c)?, *name, &header_fmt)?;
    }
    pr_sheet.set_freeze_panes(1, 0)?;
    for (idx, r) in pr_rows.iter().enumerate() {
        let row_num = u32::try_from(idx + 1)?;
        let ath_id: i64 = r.try_get("athlete_id")?;
        let url = format!("https://www.athletic.net/athlete/{ath_id}/track-and-field/");
        pr_sheet.write_string(row_num, 0, r.try_get::<String, _>("person_first")?)?;
        pr_sheet.write_string(row_num, 1, r.try_get::<String, _>("person_last")?)?;
        pr_sheet.write_string(row_num, 2, r.try_get::<String, _>("person_email")?)?;
        pr_sheet.write_string(row_num, 3, r.try_get::<String, _>("slate_school")?)?;
        pr_sheet.write_string(row_num, 4, r.try_get::<String, _>("slate_state")?)?;
        pr_sheet.write_string(row_num, 5, r.try_get::<String, _>("sport")?)?;
        pr_sheet.write_string(row_num, 6, r.try_get::<String, _>("event_category")?)?;
        pr_sheet.write_string(row_num, 7, r.try_get::<String, _>("event_short")?)?;
        pr_sheet.write_string(row_num, 8, r.try_get::<String, _>("event_name")?)?;
        pr_sheet.write_string(row_num, 9, r.try_get::<String, _>("mark_display")?)?;
        pr_sheet.write_number(row_num, 10, r.try_get::<i64, _>("sort_int")? as f64)?;
        pr_sheet.write_number(row_num, 11, f64::from(r.try_get::<i32, _>("season_year")?))?;
        pr_sheet.write_string(row_num, 12, r.try_get::<String, _>("grade_label")?)?;
        pr_sheet.write_string(row_num, 13, r.try_get::<String, _>("result_date")?)?;
        pr_sheet.write_string(row_num, 14, r.try_get::<String, _>("meet_name")?)?;
        pr_sheet.write_url_with_format(row_num, 15, url.as_str(), &url_fmt)?;
    }
    if !pr_rows.is_empty() {
        pr_sheet.autofilter(
            0,
            0,
            u32::try_from(pr_rows.len())?,
            u16::try_from(pr_cols.len() - 1)?,
        )?;
    }

    let summary_rows = sqlx::query(
        "SELECT match_status, match_method, count(*)::bigint AS cnt
         FROM athletic_data.slate_2028_matches
         GROUP BY 1, 2
         ORDER BY 1, 3 DESC",
    )
    .fetch_all(pool)
    .await?;

    let state_rows = sqlx::query(
        "SELECT
            coalesce(i.state_code, i.region, 'Unknown') AS st,
            count(*)::bigint AS total_inquiries,
            count(*) FILTER (WHERE m.match_status = 'full_match')::bigint AS full_matches,
            count(*) FILTER (WHERE m.match_status = 'possible_match')::bigint AS possible_matches
         FROM athletic_data.slate_2028_inquiries i
         LEFT JOIN athletic_data.slate_2028_matches m ON m.source_row_id = i.source_row_id
         GROUP BY 1
         ORDER BY 3 DESC, 2 DESC",
    )
    .fetch_all(pool)
    .await?;

    let sum_sheet = wb.add_worksheet().set_name("Summary")?;
    sum_sheet.write_string_with_format(0, 0, "Match Status", &header_fmt)?;
    sum_sheet.write_string_with_format(0, 1, "Match Method", &header_fmt)?;
    sum_sheet.write_string_with_format(0, 2, "Count", &header_fmt)?;
    let mut srow = 1u32;
    for r in summary_rows {
        sum_sheet.write_string(srow, 0, r.try_get::<String, _>("match_status")?)?;
        sum_sheet.write_string(srow, 1, r.try_get::<String, _>("match_method")?)?;
        sum_sheet.write_number(srow, 2, r.try_get::<i64, _>("cnt")? as f64)?;
        srow += 1;
    }

    srow += 2;
    sum_sheet.write_string_with_format(srow, 0, "State", &header_fmt)?;
    sum_sheet.write_string_with_format(srow, 1, "Total Slate Inquiries", &header_fmt)?;
    sum_sheet.write_string_with_format(srow, 2, "Full Matches", &header_fmt)?;
    sum_sheet.write_string_with_format(srow, 3, "Possible Matches", &header_fmt)?;
    srow += 1;
    for r in state_rows {
        sum_sheet.write_string(srow, 0, r.try_get::<String, _>("st")?)?;
        sum_sheet.write_number(srow, 1, r.try_get::<i64, _>("total_inquiries")? as f64)?;
        sum_sheet.write_number(srow, 2, r.try_get::<i64, _>("full_matches")? as f64)?;
        sum_sheet.write_number(srow, 3, r.try_get::<i64, _>("possible_matches")? as f64)?;
        srow += 1;
    }

    wb.save(output_xlsx)
        .with_context(|| format!("Saving {}", output_xlsx.display()))?;
    eprintln!(
        "Exported {} in {:.1}s (full_matches={}, possible_matches={}, event_prs={})",
        output_xlsx.display(),
        start.elapsed().as_secs_f64(),
        full_row_idx - 1,
        poss_row_idx - 1,
        pr_rows.len(),
    );
    Ok(())
}

fn write_match_row(
    sheet: &mut rust_xlsxwriter::Worksheet,
    row_num: u32,
    r: &sqlx::postgres::PgRow,
    url_fmt: &Format,
) -> Result<()> {
    let ath_id: Option<i64> = r.try_get("athlete_id")?;
    let url = ath_id
        .map(|id| format!("https://www.athletic.net/athlete/{id}/track-and-field/"))
        .unwrap_or_default();
    sheet.write_string(row_num, 0, r.try_get::<String, _>("match_status")?)?;
    sheet.write_string(row_num, 1, r.try_get::<String, _>("match_method")?)?;
    sheet.write_number(row_num, 2, f64::from(r.try_get::<f32, _>("confidence")?))?;
    sheet.write_string(row_num, 3, r.try_get::<String, _>("reason")?)?;
    sheet.write_number(row_num, 4, f64::from(r.try_get::<i32, _>("source_row_id")?))?;
    sheet.write_string(row_num, 5, r.try_get::<String, _>("person_first")?)?;
    sheet.write_string(row_num, 6, r.try_get::<String, _>("person_last")?)?;
    sheet.write_string(row_num, 7, r.try_get::<String, _>("person_email")?)?;
    sheet.write_string(row_num, 8, r.try_get::<String, _>("slate_school")?)?;
    sheet.write_string(row_num, 9, r.try_get::<String, _>("slate_city")?)?;
    sheet.write_string(row_num, 10, r.try_get::<String, _>("slate_state")?)?;
    sheet.write_string(row_num, 11, r.try_get::<String, _>("slate_sport")?)?;
    sheet.write_string(row_num, 12, r.try_get::<String, _>("slate_rating")?)?;
    sheet.write_string(row_num, 13, r.try_get::<String, _>("ath_name")?)?;
    sheet.write_string(row_num, 14, r.try_get::<String, _>("ath_school")?)?;
    sheet.write_string(row_num, 15, r.try_get::<String, _>("ath_state")?)?;
    sheet.write_number(row_num, 16, f64::from(r.try_get::<i32, _>("grad_year")?))?;
    sheet.write_string(row_num, 17, r.try_get::<String, _>("sports")?)?;
    sheet.write_string(row_num, 18, r.try_get::<String, _>("event_groups")?)?;
    sheet.write_number(row_num, 19, r.try_get::<i64, _>("total_marks")? as f64)?;
    sheet.write_string(row_num, 20, r.try_get::<String, _>("tfo_prs")?)?;
    sheet.write_string(row_num, 21, r.try_get::<String, _>("tfi_prs")?)?;
    sheet.write_string(row_num, 22, r.try_get::<String, _>("xc_prs")?)?;
    if !url.is_empty() {
        sheet.write_url_with_format(row_num, 23, url.as_str(), url_fmt)?;
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = Cli::parse();
    let pool = connect_pool(&cli.project_env).await?;
    match cli.cmd {
        Command::Ingest => run_ingest(&pool, &cli.input_xlsx).await?,
        Command::Candidates => run_candidates(&pool).await?,
        Command::Adjudicate {
            batch_size,
            slots_per_gpu,
        } => run_adjudicate(&pool, batch_size, slots_per_gpu).await?,
        Command::Export => run_export(&pool, &cli.output_xlsx).await?,
        Command::All {
            batch_size,
            slots_per_gpu,
        } => {
            run_ingest(&pool, &cli.input_xlsx).await?;
            run_candidates(&pool).await?;
            run_adjudicate(&pool, batch_size, slots_per_gpu).await?;
            run_export(&pool, &cli.output_xlsx).await?;
        }
    }
    Ok(())
}
