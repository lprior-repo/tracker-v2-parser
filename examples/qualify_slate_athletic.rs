use anyhow::{Context, Result, ensure};
use calamine::{Data, Range, Reader, open_workbook_auto};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fs::File,
    io::{BufRead, BufReader},
    path::PathBuf,
};

const PARTIAL: &str = "No match in checked sources (partial)";
const LABELS: [&str; 4] = ["matched", "ambiguous", PARTIAL, "not searched"];
type Counts = BTreeMap<String, usize>;
type Breakdown = BTreeMap<String, Counts>;

#[derive(Deserialize)]
struct Proof {
    row: usize,
    athlete: String,
    state: String,
    school: String,
    #[serde(rename = "proof")]
    citations: Vec<(String, String, String)>,
    also_in_missing: bool,
}

#[derive(Deserialize)]
struct Page {
    sport: String,
    year: usize,
    grade: usize,
    url: String,
    rows: Vec<[String; 5]>,
}

fn cell(row: &[Data], i: usize) -> String {
    row.get(i).map_or_else(String::new, ToString::to_string)
}
fn count(m: &mut Counts, key: &str) {
    let n = m.entry(key.to_owned()).or_default();
    *n = n.saturating_add(1);
}
fn group(m: &mut Breakdown, key: String, status: &str) {
    count(
        m.entry(if key.is_empty() {
            "Unresolved".into()
        } else {
            key
        })
        .or_default(),
        status,
    );
}
fn check_groups(table: &Range<Data>, mut groups: Breakdown) -> Result<()> {
    for r in table.rows().skip(1) {
        let counts = groups.remove(&cell(r, 0)).context("Unexpected group")?;
        ensure!(
            cell(r, 1) == counts.values().sum::<usize>().to_string(),
            "Incorrect subtotal"
        );
        for (i, label) in LABELS.into_iter().enumerate() {
            ensure!(
                cell(r, i.saturating_add(2))
                    == counts.get(label).copied().unwrap_or_default().to_string(),
                "Incorrect group count for {label}"
            );
        }
    }
    ensure!(groups.is_empty(), "Missing subtotal");
    Ok(())
}
fn main() -> Result<()> {
    let mut args = env::args_os().skip(1).map(PathBuf::from);
    let mut book = open_workbook_auto(args.next().context("Workbook required")?)?;
    let review = args.next().context("Review directory required")?;
    let captures = args.next().context("Captures directory required")?;
    let (mut receipts, samples) = inputs(&review, &captures)?;
    let mut downgrades = 0usize;
    let mut regions = Breakdown::new();
    let mut prior = Breakdown::new();
    let mut audit = Stats::default();
    let results = book.worksheet_range("Results")?;
    ensure!(results.width() == 32, "Missing results columns");
    for (i, r) in results.rows().skip(1).enumerate() {
        let id = i.saturating_add(2);
        ensure!(cell(r, 0) == id.to_string(), "Row out of order at {id}");
        ensure!(cell(r, 24) == "2028", "Wrong cohort at {id}");
        let status = cell(r, 4);
        ensure!(
            LABELS.contains(&status.as_str()),
            "Unexpected status at {id}"
        );
        count(&mut audit.totals, "Slate rows");
        count(&mut audit.totals, &status);
        group(&mut regions, cell(r, 3), &status);
        group(&mut prior, cell(r, 19), &status);
        let track = !cell(r, 15).is_empty();
        let xc = !cell(r, 17).is_empty();
        for (enabled, label) in [
            (track, "Track sources checked"),
            (xc, "XC sources checked"),
            (track && xc, "Both sports checked"),
        ] {
            if enabled {
                count(&mut audit.totals, label);
            }
        }
        if status == "ambiguous"
            && cell(r, 19) == "matched"
            && cell(r, 13).starts_with("Conflicting athlete, class or school evidence")
        {
            let prior = receipts
                .remove(&id)
                .context("No prior identity for downgrade")?;
            ensure!(
                [cell(r, 5), cell(r, 6)]
                    .iter()
                    .any(|s| s.split('/').nth(4) == Some(&prior.athlete)),
                "Changed downgrade ID"
            );
            downgrades = downgrades.saturating_add(1);
        }
        if status != "matched" {
            ensure!(
                cell(r, 12).is_empty(),
                "Confidence without evidence at {id}"
            );
            if status != "ambiguous" {
                ensure!(
                    (status == PARTIAL) == (track || xc)
                        && cell(r, 5).is_empty()
                        && cell(r, 6).is_empty(),
                    "Contradictory coverage at {id}"
                );
            }
            continue;
        }
        check_match(
            id,
            r,
            receipts.remove(&id).context("Missing proof")?,
            &samples,
            &mut audit,
        )?;
    }
    let Stats {
        mut totals,
        kinds,
        sample_counts,
        ..
    } = audit;
    ensure!(receipts.is_empty(), "Unaccounted proof");
    println!(
        "Totals {totals:?}\nTransitions {prior:?}\nEvidence {kinds:?}\nSample {sample_counts:?}\nState groups {}",
        regions.len()
    );
    check_groups(&book.worksheet_range("By state")?, regions)?;
    check_groups(&book.worksheet_range("Status changes")?, prior)?;
    for r in book.worksheet_range("Coverage")?.rows().skip(1) {
        let label = cell(r, 0);
        if let Some(n) = totals.remove(&label) {
            ensure!(
                n.to_string() == cell(r, 1),
                "Incorrect coverage for {label}"
            );
        }
    }
    ensure!(totals.is_empty(), "Missing coverage labels {totals:?}");
    println!("Downgrades {downgrades}");
    println!("Workbook verified");
    Ok(())
}

#[derive(Default)]
struct Stats {
    profiles: BTreeSet<String>,
    totals: Counts,
    kinds: Counts,
    sample_counts: Counts,
}
type Samples = BTreeMap<(String, String, String), (String, String)>;
fn check_match(
    id: usize,
    r: &[Data],
    p: Proof,
    samples: &Samples,
    audit: &mut Stats,
) -> Result<()> {
    let Stats {
        profiles,
        totals,
        kinds,
        sample_counts,
    } = audit;

    ensure!(
        profiles.insert(p.athlete.clone())
            && p.state == cell(r, 3)
            && !p.school.is_empty()
            && !cell(r, 8).is_empty()
            && !cell(r, 2).is_empty()
            && cell(r, 12) == "High"
            && cell(r, 18).starts_with("https://"),
        "Identity check failed at {id}"
    );
    if p.also_in_missing {
        count(totals, "Supported by other evidence");
    }
    let mut sports = BTreeSet::new();
    for (kind, team, url) in p.citations {
        count(kinds, &kind);
        let cross = kind.starts_with("XC");
        ensure!(sports.insert(cross), "Repeated sport at {id}");
        let (col, detail) = if cross { (6, 22usize) } else { (5, 20usize) };
        ensure!(
            cell(r, col).split('/').nth(4) == Some(&p.athlete)
                && !cell(r, detail).is_empty()
                && cell(r, detail.saturating_add(1)) == url,
            "Citation mismatch at {id}"
        );
        if kind == "XC ranking" {
            let (school, state) = samples
                .get(&(url, p.athlete.clone(), team))
                .context("Missing grade 11 ranking")?;
            ensure!(
                *state == p.state && !school.is_empty(),
                "XC state mismatch at {id}"
            );
            count(sample_counts, "XC ranking receipts");
            if *school == cell(r, 8) {
                count(sample_counts, "Exact displayed school label");
            }
        }
    }
    ensure!(
        !sports.is_empty()
            && sports.contains(&true) != cell(r, 6).is_empty()
            && sports.contains(&false) != cell(r, 5).is_empty(),
        "Unsupported profile at {id}"
    );
    count(
        totals,
        if sports.len() == 2 {
            "Both sports matched"
        } else if sports.contains(&true) {
            "XC only"
        } else {
            "Track only"
        },
    );
    Ok(())
}

fn inputs(
    review: &std::path::Path,
    captures: &std::path::Path,
) -> Result<(BTreeMap<usize, Proof>, Samples)> {
    let proofs: Vec<Proof> =
        serde_json::from_reader(BufReader::new(File::open(review.join("proof.json"))?))?;
    let mut receipts = BTreeMap::new();

    for p in proofs {
        ensure!(receipts.insert(p.row, p).is_none(), "Repeated source row");
    }
    let mut samples = BTreeMap::new();
    for line in BufReader::new(File::open(captures.join("slate-browser-rankings.ndjson"))?).lines()
    {
        let p: Page = serde_json::from_str(&line?)?;
        if p.sport == "XC" && p.year == 2026 && p.grade == 11 {
            for [_, athlete, team, school, state] in p.rows {
                samples.insert((p.url.clone(), athlete, team), (school, state));
            }
        }
    }

    Ok((receipts, samples))
}
