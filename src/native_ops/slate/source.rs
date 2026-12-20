use anyhow::{Context, Result, ensure};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::path::Path;
use url::Url;

use crate::model::{PageContext, PageKind, Source, Target};
use crate::sources::milesplit;

#[derive(Serialize)]
pub(super) struct Observation {
    pub(super) name: String,
    pub(super) school: String,
    pub(super) mark: String,
    pub(super) event: String,
    pub(super) meet: Option<String>,
    pub(super) date: String,
    pub(super) source_url: String,
    pub(super) source_line: Option<u64>,
    pub(super) source_locator: Option<String>,
    pub(super) state: String,
    pub(super) evidence: &'static str,
}

#[derive(Serialize)]
pub(super) struct SourceFlag {
    source_url: String,
    reason: String,
    count: usize,
}

impl SourceFlag {
    pub(super) fn new(url: &str, reason: String, count: usize) -> Self {
        Self {
            source_url: url.to_owned(),
            reason,
            count,
        }
    }
}

#[derive(Default)]
pub(super) struct Batch {
    pub(super) observations: Vec<Observation>,
    pub(super) flags: Vec<SourceFlag>,
}

#[derive(Clone, Copy)]
struct Row<'a> {
    evidence: &'a Value,
    date: Option<&'a str>,
    event: &'a str,
    mark: &'a str,
}

pub(super) fn read(captures: &Path, url: &str, competition: i32, graduation: i32) -> Result<Batch> {
    let parsed = Url::parse(url).context("parse MileSplit result URL")?;
    let state = parsed
        .host_str()
        .and_then(|host| host.split_once('.'))
        .filter(|(prefix, domain)| prefix.len() == 2 && *domain == "milesplit.com")
        .map_or_else(String::new, |(prefix, _)| prefix.to_ascii_uppercase());

    ensure!(
        parsed.path().trim_end_matches('/').ends_with("/raw"),
        "expected a raw result page"
    );
    let key = format!("{:x}", Sha256::digest(url.as_bytes()));
    let path = captures.join(key);
    ensure!(
        std::fs::metadata(&path)?.len() <= 16 * 1024 * 1024,
        "capture exceeds parser limit"
    );
    let body = std::fs::read_to_string(path).context("read retained public result capture")?;
    let target = Target::get(
        Source::MileSplit,
        PageKind::Results,
        url.to_owned(),
        PageContext {
            season: Some(competition),
            ..PageContext::default()
        },
    );
    let page =
        milesplit::parse(&target, &body).context("parse using Scraper V2 MileSplit parser")?;
    let raw = page
        .unassigned_results
        .iter()
        .filter(|row| !row.is_relay)
        .map(|row| Row {
            evidence: &row.raw,
            date: row.date.as_deref(),
            event: &row.event,
            mark: &row.mark,
        });
    let identified = page
        .performances
        .iter()
        .filter(|row| !row.is_relay)
        .filter_map(|row| {
            Some(Row {
                evidence: row.source_values.as_ref()?,
                date: row.date.as_deref(),
                event: &row.event,
                mark: &row.mark,
            })
        });
    Ok(raw
        .chain(identified)
        .fold(Batch::default(), |mut batch, row| {
            match observation(url, &state, row, competition, graduation) {
                Ok(Some(row)) => batch.observations.push(row),
                Ok(None) => {}
                Err(error) => batch
                    .flags
                    .push(SourceFlag::new(url, format!("{error:#}"), 1)),
            }
            batch
        }))
}

fn observation(
    url: &str,
    state: &str,
    row: Row<'_>,
    competition: i32,
    graduation: i32,
) -> Result<Option<Observation>> {
    let date = row.date.context("missing meet date")?;
    let year = graduation_year(
        date,
        row.evidence["grade"].as_str().context("missing grade")?,
        competition,
    )
    .context("unqualified grade or event date")?;
    if year != graduation {
        return Ok(None);
    }
    let name = row.evidence["name"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .context("missing athlete name")?;
    let school = row.evidence["team"]
        .as_str()
        .filter(|value| !value.trim().is_empty())
        .context("missing school")?;
    let source_line = row.evidence["line_ordinal"]
        .as_u64()
        .context("missing source line")?;
    Ok(Some(Observation {
        name: name.to_owned(),
        school: school.to_owned(),
        event: row.event.to_owned(),
        mark: row.mark.to_owned(),
        meet: row.evidence["meet_name"].as_str().map(str::to_owned),
        date: date.to_owned(),
        source_url: url.to_owned(),
        source_line: Some(source_line),
        source_locator: None,
        state: state.to_owned(),
        evidence: "MileSplit",
    }))
}

fn graduation_year(date: &str, grade: &str, competition: i32) -> Option<i32> {
    let mut iso = date.split('-');
    let year: i32 = iso.next()?.parse().ok()?;
    let month: i32 = iso.next()?.parse().ok()?;
    let day: i32 = iso.next()?.parse().ok()?;
    if year != competition
        || !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || iso.next().is_some()
    {
        return None;
    }
    let grade = match grade.trim().to_ascii_lowercase().as_str() {
        "fr" | "freshman" => 9,
        "so" | "sophomore" => 10,
        "jr" | "junior" => 11,
        "sr" | "senior" => 12,
        number => number.parse().ok()?,
    };
    match grade {
        9..=12 => year
            .checked_add(i32::from(month >= 8))?
            .checked_add(12_i32.checked_sub(grade)?),
        2000..=2100 => Some(grade),
        _ => None,
    }
}
