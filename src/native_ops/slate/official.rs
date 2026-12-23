use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use super::source::Observation;

#[derive(Deserialize)]
struct VerifiedExport {
    path: PathBuf,
    sha256: String,
    state: String,
}

#[derive(Deserialize)]
struct Cohort {
    season: i32,
    graduation_year: i32,
    state: String,
    candidates: Vec<Candidate>,
}

#[derive(Deserialize)]
struct Candidate {
    name: String,
    school: School,
    observations: Vec<ResultEvidence>,
}

#[derive(Deserialize)]
struct School {
    name: String,
    state: String,
}

#[derive(Deserialize)]
struct ResultEvidence {
    event: String,
    meet_name: Option<String>,
    meet_date: String,
    report_url: String,
    source_row: String,
}

pub(super) fn rows(
    manifest: &Path,
    competition_year: i32,
    graduation_year: i32,
) -> Result<(usize, Vec<Observation>)> {
    let exports: Vec<VerifiedExport> = serde_json::from_slice(&std::fs::read(manifest)?)?;
    let count = exports.len();
    let states = exports
        .iter()
        .map(|export| export.state.clone())
        .collect::<BTreeSet<_>>();
    let observations = exports
        .into_iter()
        .try_fold(Vec::new(), |mut rows, export| {
            let bytes = std::fs::read(&export.path)
                .with_context(|| format!("read {} cohort", export.state))?;
            ensure!(
                format!("{:x}", Sha256::digest(&bytes)) == export.sha256,
                "cohort digest differs for {}",
                export.state
            );
            let cohort: Cohort = serde_json::from_slice(&bytes)?;
            ensure!(
                cohort.season == competition_year
                    && cohort.graduation_year == graduation_year
                    && cohort.state == export.state,
                "cohort scope differs for {}",
                export.state
            );
            rows.extend(
                cohort
                    .candidates
                    .into_iter()
                    .filter(|candidate| states.contains(&candidate.school.state))
                    .flat_map(official_observations),
            );
            Ok::<_, anyhow::Error>(rows)
        })?;
    Ok((count, observations))
}

fn official_observations(candidate: Candidate) -> impl Iterator<Item = Observation> {
    candidate
        .observations
        .into_iter()
        .map(move |evidence| Observation {
            name: candidate.name.clone(),
            school: candidate.school.name.clone(),
            mark: String::new(),
            event: evidence.event,
            meet: evidence.meet_name,
            date: evidence.meet_date,
            source_url: evidence.report_url,
            source_line: None,
            source_locator: Some(evidence.source_row),
            state: candidate.school.state.clone(),
            evidence: "Official results",
        })
}
