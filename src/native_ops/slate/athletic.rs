pub mod api;
pub mod browser;
mod bulk;
mod checkpoint;
mod evidence;
mod excel;
mod inventory;
pub mod manage;
mod postgres;
mod worker;

use super::workbook::{athlete_key, school_key};
use crate::sources::athleticnet::{directory::state_code, values::public_name};
use anyhow::{Context, Result, ensure};
use calamine::{Data, DataType, Reader, open_workbook_auto};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::PathBuf,
};

const PARTIAL: &str = "No match in checked sources (partial)";
const STATUSES: [&str; 4] = ["matched", "ambiguous", PARTIAL, "not searched"];
const HEAD: [&str; 32] = [
    "Source row ID",
    "Slate name",
    "Slate school",
    "State",
    "Status",
    "Track candidate URL",
    "XC candidate URL",
    "Sport",
    "Athletic.net school",
    "Sport evidence",
    "Evidence URL",
    "School sources compared",
    "Confidence",
    "Reason",
    "Track coverage (partial)",
    "Example track source",
    "XC coverage (partial)",
    "Example XC source",
    "School directory URL",
    "Previous status",
    "Track evidence",
    "Track evidence URL",
    "XC evidence",
    "XC evidence URL",
    "Graduation class",
    "Indoor evidence",
    "Indoor source",
    "Outdoor evidence",
    "Outdoor source",
    "Event groups and events",
    "Available marks",
    "Review flags",
];
type Row = [String; 32];
type School = (String, String);

#[derive(Clone, Debug, clap::Args)]
pub struct Args {
    #[arg(long)]
    workbook: PathBuf,
    #[arg(long)]
    captures: PathBuf,
    #[arg(long)]
    bulk_csv: Option<PathBuf>,
    #[arg(long)]
    graduation_year: i32,
    #[arg(long)]
    output: PathBuf,
    #[arg(long)]
    reviewed: Option<PathBuf>,
    #[arg(long)]
    inventory: Option<PathBuf>,
    #[arg(long,requires_all=["inventory","project_env"],conflicts_with="pg_socket")]
    restate_listen_port: Option<u16>,
    #[arg(long, requires = "restate_listen_port")]
    project_env: Option<PathBuf>,
    #[arg(long, requires = "reviewed")]
    refresh: bool,
    #[arg(long)]
    xc_races: Option<PathBuf>,
    #[arg(long, requires = "pg_database", conflicts_with = "reviewed")]
    pg_socket: Option<PathBuf>,
    #[arg(long, requires = "pg_socket")]
    pg_database: Option<String>,
    #[arg(long, default_value_t = 5432)]
    pg_port: u16,
}

struct Member {
    id: usize,
    name: String,
    school: String,
    state: String,
    key: String,
}

impl Member {
    fn campus(&self) -> School {
        (self.state.clone(), school_key(&self.school))
    }
}

fn read(args: &Args) -> Result<Vec<Member>> {
    let range = open_workbook_auto(&args.workbook)?.worksheet_range("Export")?;
    ensure!(
        range.start().is_some_and(|(row, _)| row == 0),
        "Expected headers in row 1"
    );
    let mut rows = range.rows();
    let header = rows.next().context("Empty Slate Export")?;
    let col = |label: &str| -> Result<usize> {
        let mut matches = header
            .iter()
            .enumerate()
            .filter(|(_, v)| v.get_string() == Some(label));
        let (i, _) = matches.next().with_context(|| format!("Missing {label}"))?;
        ensure!(matches.next().is_none(), "Duplicate {label}");
        Ok(i)
    };
    let first = col("Person First")?;
    let last = col("Person Last")?;
    let school = col("Schools Name")?;
    let region = col("Address Mailing / Permanent Region")?;
    rows.enumerate()
        .map(|(i, row)| {
            let text = |index| {
                row.get(index)
                    .and_then(Data::get_string)
                    .map_or("", str::trim)
            };
            let name = [text(first), text(last)].join(" ").trim().to_owned();
            let key = if text(first).is_empty() || text(last).is_empty() || !public_name(&name) {
                String::new()
            } else {
                athlete_key(&name)
            };
            Ok(Member {
                id: i.checked_add(2).context("Row overflow")?,
                school: text(school).to_owned(),
                state: state_code(text(region)).map_or("", |s| s).to_owned(),
                name,
                key,
            })
        })
        .collect()
}

#[derive(Clone)]
struct Hit {
    athlete: String,
    team: String,
    school: String,
    xc: bool,
    url: String,
    detail: String,
}
#[derive(Default)]
struct Index {
    entries: BTreeMap<(School, String), Vec<Hit>>,
    schools: BTreeMap<School, BTreeSet<String>>,
    coverage: BTreeMap<School, BTreeMap<bool, String>>,
    pages: BTreeMap<String, BTreeSet<u64>>,
    observations: BTreeSet<(String, String, String, String)>,
    excluded: usize,
    inventory: inventory::Catalog,
    evidence: evidence::Evidence,
}
impl Index {
    fn add(&mut self, name: &str, state: &str, h: Hit) {
        self.inventory.record(name, state, &h, true);
        let key = athlete_key(name);
        let campus = (state.to_owned(), school_key(&h.school));
        if !public_name(name)
            || key.split_whitespace().count() < 2
            || campus.1.is_empty()
            || [&h.athlete, &h.team]
                .iter()
                .any(|s| s.parse::<u64>().map_or(true, |v| v == 0))
        {
            self.excluded = self.excluded.saturating_add(1);
            return;
        }
        self.observations.insert((
            h.url.clone(),
            h.athlete.clone(),
            h.team.clone(),
            key.clone(),
        ));
        if state_code(state).is_none() {
            self.excluded = self.excluded.saturating_add(1);
            return;
        }
        self.schools
            .entry(campus.clone())
            .or_default()
            .insert(h.team.clone());
        self.coverage
            .entry(campus.clone())
            .or_default()
            .entry(h.xc)
            .or_insert_with(|| h.url.clone());
        self.entries.entry((campus, key)).or_default().push(h);
    }

    fn compare(&self, m: &Member, duplicates: bool) -> Row {
        let campus = m.campus();
        let valid = !m.key.is_empty() && !campus.0.is_empty() && !campus.1.is_empty();
        let mut row = Row::default();
        let [
            id,
            name,
            school,
            state,
            status,
            tf,
            xc,
            sport,
            team,
            description,
            url,
            scope,
            confidence,
            reason,
            tc,
            ts,
            cc,
            cs,
            _,
            _,
            te,
            tu,
            ce,
            cu,
            ..,
        ] = &mut row;
        *id = m.id.to_string();
        name.clone_from(&m.name);
        school.clone_from(&m.school);
        state.clone_from(&m.state);
        *tc = "Not searched".into();
        *cc = "Not searched".into();
        *status = "not searched".into();
        *reason = "No verified school source for this row.".into();
        let Some(sources) = self.coverage.get(&campus).filter(|_| valid) else {
            return row;
        };
        let hits: &[Hit] = self
            .entries
            .get(&(campus.clone(), m.key.clone()))
            .map_or(&[], Vec::as_slice);
        let unique = self.schools.get(&campus).is_some_and(|ids| ids.len() == 1);
        if !unique && hits.is_empty() {
            return row;
        }
        if let Some(u) = sources.get(&false) {
            *tc = "Partial".into();
            ts.clone_from(u);
        }
        if let Some(u) = sources.get(&true) {
            *cc = "Partial".into();
            cs.clone_from(u);
        }
        *scope = scope_label(!ts.is_empty(), !cs.is_empty()).into();
        if hits.is_empty() {
            *status = PARTIAL.into();
            *reason = "Only the saved school sources were compared.".into();
            return row;
        }
        let ids = hits.iter().map(|h| &h.athlete).collect::<BTreeSet<_>>();
        for h in hits {
            let (link, evidence, source, slug) = if h.xc {
                (&mut *xc, &mut *ce, &mut *cu, "cross-country")
            } else {
                (&mut *tf, &mut *te, &mut *tu, "track-and-field")
            };
            if link.is_empty() {
                *link = format!("https://www.athletic.net/athlete/{}/{slug}", h.athlete);
                evidence.clone_from(&h.detail);
                source.clone_from(&h.url);
                team.clone_from(&h.school);
            }
        }
        *sport = scope_label(!tf.is_empty(), !xc.is_empty()).into();
        *description = joined(te, ce);
        *url = joined(tu, cu);
        if !unique || duplicates || ids.len() != 1 {
            *status = "ambiguous".into();
            *reason =
                "Multiple possible Slate rows, teams or profiles. Example candidate only.".into();
        } else {
            *status = "matched".into();
            *confidence = "High".into();
            *reason =
                "Unique name, team, school, state and class evidence in saved sources.".into();
        }
        row
    }
}

fn joined(a: &str, b: &str) -> String {
    [a, b]
        .into_iter()
        .filter(|v| !v.is_empty())
        .collect::<Vec<_>>()
        .join(" | ")
}
const fn scope_label(track: bool, xc: bool) -> &'static str {
    match (track, xc) {
        (true, true) => "Track & field + XC",
        (true, false) => "Track & field",
        (false, true) => "XC",
        _ => "",
    }
}

fn comparison(idx: &Index, members: &[Member]) -> Vec<Row> {
    let mut seen = BTreeSet::new();
    let repeats = members
        .iter()
        .map(|m| (m.campus(), m.key.clone()))
        .filter(|k| !seen.insert(k.clone()))
        .collect::<BTreeSet<_>>();
    let mut rows = members
        .iter()
        .map(|m| idx.compare(m, repeats.contains(&(m.campus(), m.key.clone()))))
        .collect::<Vec<_>>();
    let mut claims = BTreeMap::new();
    rows.iter().filter_map(|r| r.get(5..7)).for_each(|urls| {
        urls.iter()
            .filter_map(|s| s.split('/').nth(4))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .for_each(|aid| {
                let n = claims.entry(aid.to_owned()).or_insert(0_usize);
                *n = n.saturating_add(1);
            });
    });
    for r in &mut rows {
        let [
            _,
            _,
            _,
            _,
            status,
            tf,
            xc,
            _,
            _,
            _,
            _,
            _,
            confidence,
            reason,
            ..,
        ] = r;
        if [tf, xc]
            .iter()
            .filter_map(|s| s.split('/').nth(4))
            .any(|a| claims.get(a).is_some_and(|n| *n > 1))
        {
            *status = "ambiguous".into();
            confidence.clear();
            *reason = "Profile claimed by several Slate rows.".into();
        }
    }
    rows
}

pub async fn run(args: &Args) -> Result<()> {
    if let Some(port) = args.restate_listen_port {
        return worker::serve(args, port).await;
    }
    execute(args).await.map(|_| ())
}
async fn execute(args: &Args) -> Result<Value> {
    ensure!(
        (1900..=2100).contains(&args.graduation_year),
        "Invalid class"
    );
    ensure!(!args.output.exists(), "Choose a new results file");
    if let Some(path) = &args.inventory {
        ensure!(
            !path.exists() && path != &args.output,
            "Choose a new, distinct inventory file"
        );
    }
    let hash =
        || -> Result<String> { Ok(format!("{:x}", Sha256::digest(fs::read(&args.workbook)?))) };
    let digest = hash()?;
    let members = read(args)?;
    ensure!(!members.is_empty(), "No Slate data");
    let mut idx = checkpoint::load(args)?;
    if let Some(path) = &args.bulk_csv {
        bulk::load(path, &mut idx, args.graduation_year)?;
    }
    postgres::load(args, &mut idx).await?;
    eprintln!(
        "Loaded {} public profile IDs. Comparing {} Slate rows.",
        idx.inventory.people.len(),
        members.len()
    );
    let (mut rows, mut summary) = if let Some(dir) = &args.reviewed {
        checkpoint::reviewed(dir, &digest, &members, &idx, args.graduation_year)?
    } else {
        let mut fresh = comparison(&idx, &members);
        inventory::reject_conflicts(&mut fresh, &idx);
        (fresh, Value::Null)
    };
    if args.refresh {
        inventory::refresh(&mut rows, &idx, &members)?;
        inventory::reconcile_states(&mut rows, &mut idx)?;
        if let Some(audit) = summary.get_mut("audit").and_then(Value::as_object_mut) {
            let supported = rows
                .iter()
                .filter(|r| {
                    r.get(4).is_some_and(|s| s == "matched")
                        && inventory::profile(r)
                            .is_some_and(|id| idx.inventory.missing.contains(id))
                })
                .count();
            audit.insert("confirmed_overlap".into(), Value::from(supported));
        }
    }
    evidence::enrich(&mut rows, &idx, args.graduation_year)?;
    if let Some(path) = &args.inventory {
        inventory::publish(path, &rows, &idx, args.graduation_year, &digest)?;
    }
    ensure!(hash()? == digest, "Slate source changed during comparison");
    excel::publish(args, &rows, &idx, &summary, &digest)?;
    if args.restate_listen_port.is_some() {
        return worker::store(args, &idx, &rows, &digest).await;
    }
    Ok(Value::Null)
}
