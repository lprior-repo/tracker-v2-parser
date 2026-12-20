pub mod athletic;
mod official;
mod source;
mod table;
mod workbook;

use anyhow::{Context, Result, ensure};
use clap::Args;
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use source::{Observation, SourceFlag};
use workbook::Slate;

#[derive(Debug, Args)]
pub struct SlateReconcileArgs {
    #[arg(long)]
    workbook: PathBuf,
    #[arg(long, requires = "source_urls")]
    captures: Option<PathBuf>,
    #[arg(long, requires = "captures")]
    source_urls: Option<PathBuf>,
    #[arg(long)]
    official_manifest: Option<PathBuf>,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    competition_year: i32,
    #[arg(long)]
    graduation_year: i32,
}

#[derive(Default, Serialize)]
struct Report {
    competition_year: i32,
    graduation_year: i32,
    source_files: usize,
    official_exports: usize,
    slate_rows: usize,
    matches: BTreeMap<usize, Vec<Observation>>,
    review: Vec<Review>,
    provider_only: BTreeMap<String, Vec<Observation>>,
    source_flags: Vec<SourceFlag>,
}

#[derive(Serialize)]
struct Review {
    reason: &'static str,
    slate_rows: Vec<usize>,
    observation: Observation,
}

#[derive(Serialize)]
struct Totals {
    source_files: usize,
    official_exports: usize,
    slate_rows: usize,
    matched_slate_rows: usize,
    matched_blank_sport: usize,
    identity_review_count: usize,
    provider_only_names: usize,
    source_flag_count: usize,
}

impl Report {
    fn reconcile(mut self, slate: &Slate, observation: Observation) -> Self {
        let name = workbook::athlete_key(&observation.name);
        let school = workbook::school_key(&observation.school);
        let exact = slate.by_identity.get(&(name.clone(), school));
        match exact.map(Vec::as_slice) {
            Some([row]) => self.matches.entry(*row).or_default().push(observation),
            Some(rows) => self.review.push(Review {
                reason: "duplicate_name_and_school",
                slate_rows: rows.to_vec(),
                observation,
            }),
            None => match slate.by_name.get(&name) {
                Some(rows) => self.review.push(Review {
                    reason: "school_unconfirmed",
                    slate_rows: rows.clone(),
                    observation,
                }),
                None => self
                    .provider_only
                    .entry(name)
                    .or_default()
                    .push(observation),
            },
        }
        self
    }

    fn totals(&self, slate: &Slate) -> Totals {
        Totals {
            source_files: self.source_files,
            official_exports: self.official_exports,
            slate_rows: self.slate_rows,
            matched_slate_rows: self.matches.len(),
            matched_blank_sport: self
                .matches
                .keys()
                .filter(|row| slate.blank_sport.contains(row))
                .count(),
            identity_review_count: self.review.len(),
            provider_only_names: self.provider_only.len(),
            source_flag_count: self.source_flags.len(),
        }
    }
}

pub fn run(args: &SlateReconcileArgs) -> Result<()> {
    ensure!(
        (1900..=2100).contains(&args.competition_year),
        "invalid competition year"
    );
    ensure!(
        (1900..=2100).contains(&args.graduation_year),
        "invalid graduation year"
    );
    let slate = workbook::read(&args.workbook)?;
    ensure!(
        args.source_urls.is_some() || args.official_manifest.is_some(),
        "provide reviewed cohort exports or retained result URLs"
    );
    let report = Report {
        competition_year: args.competition_year,
        graduation_year: args.graduation_year,
        slate_rows: slate.rows,
        ..Report::default()
    };
    let report = match (args.source_urls.as_deref(), args.captures.as_deref()) {
        (Some(path), Some(captures)) => read_captures(report, &slate, path, captures)?,
        _ => report,
    };
    let report = match args.official_manifest.as_deref() {
        Some(path) => {
            let (count, rows) = official::rows(path, args.competition_year, args.graduation_year)?;
            rows.into_iter().fold(
                Report {
                    official_exports: count,
                    ..report
                },
                |report, row| report.reconcile(&slate, row),
            )
        }
        None => report,
    };
    std::fs::create_dir_all(&args.output)?;
    let totals = report.totals(&slate);
    write_json(&args.output.join("reconciliation.json"), &report)?;
    write_json(&args.output.join("totals.json"), &totals)?;
    table::write(&args.output, &report, &slate)?;
    println!("{}", serde_json::to_string(&totals)?);
    Ok(())
}

fn read_captures(
    mut report: Report,
    slate: &Slate,
    url_file: &Path,
    captures: &Path,
) -> Result<Report> {
    let urls = std::fs::read_to_string(url_file).context("read source URL list")?;
    let urls = urls
        .lines()
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .collect::<BTreeSet<_>>();
    ensure!(!urls.is_empty(), "source URL list is empty");
    report.source_files = urls.len();
    Ok(urls.iter().fold(report, |mut report, url| {
        match source::read(
            captures,
            url,
            report.competition_year,
            report.graduation_year,
        ) {
            Ok(batch) => {
                report.source_flags.extend(batch.flags);
                batch
                    .observations
                    .into_iter()
                    .fold(report, |report, row| report.reconcile(slate, row))
            }
            Err(error) => {
                report
                    .source_flags
                    .push(SourceFlag::new(url, format!("{error:#}"), 1));
                report
            }
        }
    }))
}

fn write_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().context("resolve report directory")?;
    let mut temporary = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(&mut temporary, value)?;
    temporary.write_all(b"\n")?;
    temporary.as_file().sync_all()?;
    temporary.persist(path)?;
    Ok(())
}
