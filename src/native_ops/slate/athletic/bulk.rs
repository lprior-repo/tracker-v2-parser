use super::{Hit, Index, evidence::Entry, public_name, state_code};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};
use url::Url;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    athlete_id: String,
    name: String,
    team_id: String,
    school: String,
    state: String,
    sport: String,
    season: i32,
    grade: i32,
    division: String,
    event: String,
    mark: String,
    result_url: String,
}

fn valid_id(s: &str) -> bool {
    s.parse::<u64>()
        .is_ok_and(|id| id > 0 && id.to_string() == s)
}
fn check(r: &Record) -> Result<i32> {
    ensure!(
        valid_id(&r.athlete_id) && valid_id(&r.team_id),
        "Missing athlete or team ID"
    );
    ensure!(
        public_name(&r.name) && state_code(&r.state) == Some(r.state.as_str()),
        "Invalid name or state"
    );
    ensure!(
        matches!(r.sport.as_str(), "Outdoor" | "Indoor" | "XC")
            && matches!(r.division.as_str(), "Girls" | "Boys"),
        "Sport or division"
    );
    ensure!(
        (1900..=2100).contains(&r.season) && (9..=12).contains(&r.grade),
        "Season or grade"
    );
    ensure!(
        [&r.school, &r.mark, &r.name, &r.event]
            .iter()
            .all(|v| !v.is_empty() && v.len() <= 250 && !v.chars().any(char::is_control)),
        "Invalid school or event data"
    );
    let id = r
        .result_url
        .strip_prefix("https://www.athletic.net/result/")
        .context("Missing result URL")?;
    ensure!(
        !id.is_empty()
            && id.len() <= 100
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
            && Url::parse(&r.result_url).is_ok(),
        "Result URL"
    );
    r.season
        .checked_add(if r.sport == "XC" { 13 } else { 12 })
        .and_then(|v| v.checked_sub(r.grade))
        .context("Class overflow")
}
fn accept(idx: &mut Index, r: &Record, class: i32, target: i32) {
    idx.inventory
        .page(&r.result_url, &r.sport, r.season, "Bulk result");
    idx.evidence.add(Entry {
        id: &r.athlete_id,
        name: &r.name,
        state: &r.state,
        sport: &r.sport,
        season: r.season,
        sex: &r.division,
        event: &r.event,
        mark: &r.mark,
        result: &r.result_url,
        url: &r.result_url,
    });
    let hit = Hit {
        athlete: r.athlete_id.clone(),
        team: r.team_id.clone(),
        school: r.school.clone(),
        xc: r.sport == "XC",
        url: r.result_url.clone(),
        detail: format!(
            "{} {} · {} · {}, grade {}",
            r.season, r.sport, r.event, r.mark, r.grade
        ),
    };
    if class == target {
        idx.add(&r.name, &r.state, hit);
    } else {
        idx.inventory.other_grade(&r.athlete_id, class);
        idx.inventory.record(&r.name, &r.state, &hit, false);
    }
}
pub(super) fn load(path: &Path, idx: &mut Index, target: i32) -> Result<()> {
    let mut reader = csv::ReaderBuilder::new()
        .trim(csv::Trim::All)
        .flexible(true)
        .from_path(path)?;
    ensure!(reader.headers()?.iter().eq("athlete_id,name,team_id,school,state,sport,season,grade,division,event,mark,result_url".split(',')),"Unexpected provider export schema");
    let mut seen = BTreeMap::new();
    let mut rejected = 0usize;
    reader
        .records()
        .enumerate()
        .try_for_each(|(n, line)| -> Result<()> {
            let record = line?;
            let parsed = (record.len() == 12)
                .then_some(&record)
                .and_then(|row| row.deserialize::<Record>(None).ok())
                .and_then(|r| check(&r).ok().map(|class| (r, class)));
            let Some((r, class)) = parsed else {
                rejected = rejected.saturating_add(1);
                eprintln!("Rejected invalid provider record {}", n.saturating_add(2));
                return Ok(());
            };
            let digest = Sha256::digest(serde_json::to_vec(&record.iter().collect::<Vec<_>>())?);
            if let Some(previous) = seen.insert(r.result_url.clone(), digest) {
                ensure!(
                    previous == digest,
                    "Conflicting provider result at record {}",
                    n.saturating_add(2)
                );
                return Ok(());
            }
            accept(idx, &r, class, target);
            Ok(())
        })?;
    idx.evidence.issues = idx.evidence.issues.saturating_add(rejected);
    eprintln!(
        "Bulk CSV: {} unique results, {rejected} rejected",
        seen.len()
    );
    ensure!(!seen.is_empty(), "No valid bulk records");
    Ok(())
}
