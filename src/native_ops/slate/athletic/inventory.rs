use super::{
    Hit, Index, Member, PARTIAL, Row, athlete_key, comparison, excel, public_name, school_key,
};
use anyhow::{Context, Result, ensure};
use calamine::{Reader, Xlsx};
use rust_xlsxwriter::Workbook;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tempfile::NamedTempFile;

#[derive(Default)]
pub(super) struct Catalog {
    pub(super) missing: BTreeSet<String>,
    masked: BTreeSet<String>,
    pub(super) people: BTreeMap<String, Profile>,
    pub(super) other: BTreeSet<String>,
    pub(super) classes: BTreeMap<String, BTreeSet<i32>>,
    pub(super) pages: BTreeMap<String, (String, i32, String)>,
}
#[derive(Default)]
pub(super) struct Profile {
    name: String,
    school: String,
    team: String,
    state: String,
    conflict: bool,
    multiple: bool,
    pub(super) sources: [Option<Source>; 3],
}
pub(super) struct Source {
    pub(super) detail: String,
    pub(super) url: String,
    pub(super) dated: bool,
    known: bool,
}
impl Profile {
    fn dated(&self) -> bool {
        self.sources.iter().flatten().any(|s| s.dated)
    }
    fn eligible(&self) -> bool {
        self.dated()
            && !self.conflict
            && !self.multiple
            && !self.state.is_empty()
            && !self.school.is_empty()
    }
}
impl Catalog {
    pub(super) fn other_grade(&mut self, aid: &str, class: i32) {
        self.other.insert(aid.to_owned());
        self.classes
            .entry(aid.to_owned())
            .or_default()
            .insert(class);
    }
    pub(super) fn page(&mut self, url: &str, sport: &str, season: i32, kind: &str) {
        self.pages
            .insert(url.into(), (sport.into(), season, kind.into()));
    }
    pub(super) fn record(&mut self, name: &str, state: &str, h: &Hit, dated: bool) {
        if !h.athlete.parse::<u64>().is_ok_and(|id| id > 0) {
            return;
        }
        if !public_name(name) {
            self.masked.insert(h.athlete.clone());
            return;
        }
        let p = self.people.entry(h.athlete.clone()).or_default();
        if !p.name.is_empty() {
            p.conflict |= p.name != name && athlete_key(&p.name) != athlete_key(name);
            p.multiple |= (!p.team.is_empty() && !h.team.is_empty() && p.team != h.team)
                || (!p.state.is_empty() && !state.is_empty() && state != p.state);
        }
        if p.name.is_empty() || dated && (!p.dated() || p.state.is_empty() && !state.is_empty()) {
            name.clone_into(&mut p.name);
            p.team.clone_from(&h.team);
            state.clone_into(&mut p.state);
            p.school.clone_from(&h.school);
        }
        let [outdoor, indoor, xc] = &mut p.sources;
        let src = if h.xc {
            xc
        } else if h
            .detail
            .split_whitespace()
            .take(2)
            .any(|v| v.eq_ignore_ascii_case("indoor"))
        {
            indoor
        } else {
            outdoor
        };
        let known = dated || h.detail.contains(", grade ") || h.detail.ends_with("th Grade");
        if src
            .as_ref()
            .is_none_or(|s| !s.dated && dated || !s.known && known)
        {
            *src = Some(Source {
                detail: h.detail.clone(),
                url: h.url.clone(),
                dated,
                known,
            });
        }
    }
}

pub(super) fn profile(row: &Row) -> Option<&str> {
    row.get(5..7)?.iter().find_map(|s| s.split('/').nth(4))
}
fn flag(row: &mut Row, why: &str) {
    let [
        _,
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
        confidence,
        reason,
        ..,
    ] = row;
    *status = "ambiguous".into();
    confidence.clear();
    *reason = why.into();
}
fn conflict(idx: &Index, aid: &str) -> bool {
    idx.inventory.other.contains(aid)
        || idx
            .inventory
            .people
            .get(aid)
            .is_none_or(|p| p.conflict || !p.dated())
}
pub(super) fn reconcile_states(rows: &mut [Row], idx: &mut Index) -> Result<()> {
    for row in rows
        .iter_mut()
        .filter(|r| r.get(4).is_some_and(|v| v == "matched"))
    {
        let aid = profile(row).context("No candidate profile")?;
        let p = idx
            .inventory
            .people
            .get_mut(aid)
            .context("No source profile")?;
        let state = row.get(3).context("No reviewed state")?;
        let verified = super::state_code(state).is_some()
            && row.get(18).is_some_and(|url| url.starts_with("https://"))
            && row.get(8).is_some_and(|name| !name.is_empty());
        if verified
            && p.state.is_empty()
            && !p.team.is_empty()
            && row
                .get(8)
                .is_some_and(|s| school_key(s) == school_key(&p.school))
        {
            p.state.clone_from(state);
        }
        if !verified || p.state != *state || !p.eligible() {
            flag(
                row,
                "Conflicting athlete, class or school evidence. Check the cited sources.",
            );
        }
    }
    Ok(())
}

pub(super) fn reject_conflicts(rows: &mut [Row], idx: &Index) {
    for r in rows
        .iter_mut()
        .filter(|r| r.get(4).is_some_and(|v| v == "matched"))
    {
        if profile(r).is_none_or(|id| {
            conflict(idx, id) || idx.inventory.people.get(id).is_none_or(|p| !p.eligible())
        }) {
            flag(
                r,
                "Conflicting athlete, class or school evidence. Check the cited sources.",
            );
        }
    }
}
pub(super) fn refresh(rows: &mut [Row], idx: &Index, members: &[Member]) -> Result<()> {
    let (trusted, claimed) = trusted_links(rows, idx, members)?;
    let mut added = 0usize;
    let mut flagged = 0usize;
    for ((m, r), mut candidate) in members
        .iter()
        .zip(rows.iter_mut())
        .zip(comparison(idx, members))
    {
        let prior = r.get(4).context("Prior status")?.clone();
        r.get_mut(19).context("Previous status")?.clone_from(&prior);
        if prior == "matched" {
            let aid = profile(r).context("Missing athlete ID")?;
            let contradictory = idx
                .entries
                .get(&(m.campus(), m.key.clone()))
                .is_some_and(|hits| hits.iter().any(|h| h.athlete != aid));
            if conflict(idx, aid)
                || contradictory
                || idx.inventory.people.get(aid).is_some_and(|p| p.multiple)
            {
                flag(
                    r,
                    "Conflicting athlete, class or school evidence. Check the cited sources.",
                );
                flagged = flagged.saturating_add(1);
            }
            continue;
        }
        if prior == "ambiguous" {
            continue;
        }
        let Some(aid) = profile(&candidate) else {
            continue;
        };
        let p = idx.inventory.people.get(aid).context("Missing profile")?;
        let link = trusted
            .get(&(m.campus(), p.team.clone()))
            .filter(|set| set.len() == 1)
            .and_then(BTreeSet::first);
        let keep = candidate.get(4).is_some_and(|s| s == "matched")
            && p.eligible()
            && !conflict(idx, aid)
            && link.is_some()
            && !claimed.contains(aid)
            && r.get(3).is_some_and(|v| v == &m.state)
            && !m.state.is_empty();
        let [
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            _,
            authority,
            previous,
            ..,
        ] = &mut candidate;
        previous.clone_from(&prior);
        if keep {
            authority.clone_from(link.context("Missing school authority")?);
            added = added.saturating_add(1);
        } else {
            flag(
                &mut candidate,
                "An exact label suggests a candidate. School identity, grade or profile uniqueness still needs review.",
            );
        }
        if prior == PARTIAL || prior == "not searched" {
            *r = candidate;
        }
    }
    eprintln!("New confirmations {added}, prior matches flagged {flagged}");
    Ok(())
}
const HEAD: [&str; 16] = [
    "Athletic.net ID",
    "Published name",
    "Example school",
    "State",
    "Team ID",
    "Class evidence",
    "Review flags",
    "Matched Slate row",
    "Outdoor evidence",
    "Outdoor source",
    "Indoor evidence",
    "Indoor source",
    "XC evidence",
    "XC source",
    "Track profile",
    "XC profile",
];
const WIDTHS: [u16; 16] = [
    19, 29, 36, 10, 14, 24, 43, 20, 58, 85, 58, 85, 58, 85, 60, 60,
];
const LIMIT: usize = 100_000;
pub(super) fn line(
    id: &str,
    p: &Profile,
    classes: Option<&BTreeSet<i32>>,
    year: i32,
    matched: Option<&String>,
) -> Vec<String> {
    let class = match (p.dated(), classes.is_some()) {
        (true, true) => "Conflicting grades".into(),
        (true, false) => year.to_string(),
        (false, true) => classes
            .filter(|v| v.len() == 1)
            .and_then(BTreeSet::first)
            .map_or_else(|| "Conflicting grades".into(), i32::to_string),
        _ => "Unconfirmed".into(),
    };
    let mut flags = Vec::new();
    if class == "Conflicting grades" {
        flags.push("Conflicting class evidence");
    }
    if p.conflict {
        flags.push("Name varies");
    }
    if p.multiple {
        flags.push("Multiple teams or states");
    }
    if p.team.is_empty() {
        flags.push("No team ID");
    }
    if p.state.is_empty() || p.school.is_empty() {
        flags.push("School or state unresolved");
    }
    let mut row = vec![
        id.into(),
        p.name.clone(),
        p.school.clone(),
        p.state.clone(),
        p.team.clone(),
        class,
        flags.join(" | "),
        matched.cloned().unwrap_or_default(),
    ];
    for item in &p.sources {
        if let Some(s) = item {
            row.extend([s.detail.clone(), s.url.clone()]);
        } else {
            row.extend([String::new(), String::new()]);
        }
    }
    let [o, i, x] = &p.sources;
    for (present, slug) in [
        (o.is_some() || i.is_some(), "track-and-field"),
        (x.is_some(), "cross-country"),
    ] {
        row.push(if present {
            format!("https://www.athletic.net/athlete/{id}/{slug}")
        } else {
            String::new()
        });
    }
    row
}

fn summary(c: &Catalog, year: i32, matches: usize, digest: &str) -> Vec<Vec<String>> {
    let mut table = vec![vec![
        "Measure".into(),
        "Count".into(),
        "Interpretation".into(),
    ]];
    let mut add =
        |key: &str, n: usize, note: &str| table.push(vec![key.into(), n.to_string(), note.into()]);
    add(
        "Distinct profile IDs",
        c.people.len(),
        "Partial inventory from local evidence. One row per public ID, including unresolved entries.",
    );
    add(
        &format!("Class of {year}"),
        c.people
            .iter()
            .filter(|(id, p)| p.dated() && !c.other.contains(*id))
            .count(),
        "Season and grade evidence. School and name flags are separate. See Other classes and Review tabs for other IDs.",
    );
    add(
        "Conflicting grades",
        c.people
            .iter()
            .filter(|(id, p)| {
                p.dated() && c.other.contains(*id)
                    || c.classes.get(*id).is_some_and(|v| v.len() > 1)
            })
            .count(),
        "Review required.",
    );
    add(
        "Other class",
        c.people
            .iter()
            .filter(|(id, p)| !p.dated() && c.classes.get(*id).is_some_and(|v| v.len() == 1))
            .count(),
        "Records with evidence of another class.",
    );
    add(
        "Unconfirmed class",
        c.people
            .iter()
            .filter(|(id, p)| !p.dated() && !c.other.contains(*id))
            .count(),
        "Roster or historical record alone cannot establish class.",
    );
    add(
        "Matched Slate rows",
        matches,
        "Only verified identities are linked. These are physical Excel row IDs.",
    );
    add(
        "Masked IDs excluded",
        c.masked
            .iter()
            .filter(|id| !c.people.contains_key(*id))
            .count(),
        "No usable public name in the archive. Excluded from profiles and matches.",
    );
    add(
        "Profiles without a team ID",
        c.people.values().filter(|p| p.team.is_empty()).count(),
        "Class evidence may be present. Missing teams cannot confirm a Slate identity.",
    );
    let mut years = BTreeMap::new();
    for (id, p) in &c.people {
        if !p.dated()
            && let Some(classes) = c.classes.get(id).filter(|v| v.len() == 1)
            && let Some(y) = classes.first()
        {
            let n = years.entry(*y).or_insert(0usize);
            *n = n.saturating_add(1);
        }
    }
    for (y, n) in years {
        add(
            &format!("Class of {y}"),
            n,
            "Included in the other class total. See Other classes tabs.",
        );
    }
    sport_summary(c, year, add);
    table.push(vec!["Slate SHA-256".into(), String::new(), digest.into()]);
    table
}

fn verify_table(
    book: &mut Xlsx<std::io::BufReader<std::fs::File>>,
    name: &str,
    rows: &[Vec<String>],
) -> Result<()> {
    let sheet = book.worksheet_range(name)?;
    ensure!(
        sheet.height() == rows.len()
            && sheet
                .rows()
                .zip(rows)
                .all(|(saved, row)| excel::same(saved, row)),
        "Mismatch in inventory sheet {name}"
    );
    Ok(())
}

pub(super) fn publish(
    path: &Path,
    rows: &[Row],
    idx: &Index,
    year: i32,
    digest: &str,
) -> Result<()> {
    let c = &idx.inventory;
    let mut links = BTreeMap::new();
    for r in rows
        .iter()
        .filter(|r| r.get(4).is_some_and(|s| s == "matched"))
    {
        let aid = profile(r).context("Missing matched ID")?;
        ensure!(
            c.people.contains_key(aid)
                && links
                    .insert(aid, r.first().context("Missing row")?)
                    .is_none(),
            "Unlinked or duplicate matched ID"
        );
    }
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| Path::new("."), |p| p);
    let mut tmp = NamedTempFile::new_in(parent)?;
    let mut book = Workbook::new();
    let mut totals = summary(c, year, links.len(), digest);
    totals.push(vec!["Marks with athlete ID".into(),idx.evidence.marks.len().to_string(),"One per result ID or, where absent, per athlete and source URL. Events may overlap across sources.".into()]);
    totals.push(vec![
        "Excluded observations".into(),
        idx.evidence.issues.to_string(),
        "Masked names, malformed entries or conflicting marks. Missing marks are not inferred."
            .into(),
    ]);
    let seasons = idx.evidence.seasons()?;
    let coverage = idx.evidence.coverage();
    let marks = idx.evidence.mark_tables();
    let sources = write_tables(&mut book, c, &totals, &seasons, &coverage, &marks)?;
    let (athletes, remaining): (Vec<_>, Vec<_>) = c
        .people
        .iter()
        .partition(|(id, p)| p.dated() && !c.other.contains(*id));
    let (others, review): (Vec<_>, Vec<_>) = remaining
        .into_iter()
        .partition(|(id, p)| !p.dated() && c.classes.get(*id).is_some_and(|v| v.len() == 1));
    let groups = [
        ("Athletes", athletes),
        ("Other classes", others),
        ("Review", review),
    ];
    let grid = |chunk: &[(&String, &Profile)]| {
        std::iter::once(HEAD.map(str::to_owned).to_vec())
            .chain(chunk.iter().map(|(id, p)| {
                line(
                    id,
                    p,
                    c.classes.get(*id),
                    year,
                    links.get(id.as_str()).copied(),
                )
            }))
            .collect::<Vec<_>>()
    };
    for (group, people) in &groups {
        for (n, chunk) in people.chunks(LIMIT).enumerate() {
            let title = format!("{group} {}", n.saturating_add(1));
            eprintln!("Writing {title}, {} profiles", chunk.len());
            excel::sheet(
                &mut book,
                &title,
                &WIDTHS,
                grid(chunk).iter().map(Vec::as_slice),
            )?;
        }
    }
    book.save_to_writer(tmp.as_file_mut())?;
    drop(book);
    tmp.as_file().sync_all()?;
    let mut saved: Xlsx<_> = calamine::open_workbook(tmp.path())?;
    verify_table(&mut saved, "Coverage", &totals)?;
    verify_table(&mut saved, "Sources", &sources)?;
    verify_table(&mut saved, "Seasons", &seasons)?;
    verify_table(&mut saved, "Event coverage", &coverage)?;
    for (i, table) in marks.iter().enumerate() {
        verify_table(&mut saved, &format!("Marks {}", i.saturating_add(1)), table)?;
    }
    for (group, people) in &groups {
        for (n, chunk) in people.chunks(LIMIT).enumerate() {
            let title = format!("{group} {}", n.saturating_add(1));
            verify_table(&mut saved, &title, &grid(chunk))?;
            eprintln!("Reopened and verified {title}");
        }
    }
    tmp.persist_noclobber(path).context("Publish inventory")?;
    println!("{}", serde_json::to_string(&totals)?);
    Ok(())
}

type Trusted = BTreeMap<(super::School, String), BTreeSet<String>>;
fn trusted_links(
    rows: &[Row],
    idx: &Index,
    members: &[Member],
) -> Result<(Trusted, BTreeSet<String>)> {
    let mut trusted = BTreeMap::new();
    let mut claimed = BTreeSet::new();
    for (m, r) in members.iter().zip(rows.iter()) {
        if r.get(4).is_some_and(|s| s == "matched") {
            let aid = profile(r).context("Reviewed ID")?;
            claimed.insert(aid.to_owned());
            let [
                _,
                _,
                _,
                state,
                _,
                _,
                _,
                _,
                school,
                _,
                _,
                _,
                _,
                _,
                _,
                _,
                _,
                _,
                authority,
                ..,
            ] = r;
            if let Some(p) = idx.inventory.people.get(aid).filter(|p| {
                p.eligible()
                    && state == &p.state
                    && state == &m.state
                    && school_key(school) == school_key(&m.school)
                    && school_key(&p.school) == school_key(&m.school)
                    && !conflict(idx, aid)
            }) {
                trusted
                    .entry((m.campus(), p.team.clone()))
                    .or_insert_with(BTreeSet::new)
                    .insert(authority.clone());
            }
        }
    }

    Ok((trusted, claimed))
}
fn sport_summary(c: &Catalog, year: i32, mut add: impl FnMut(&str, usize, &str)) {
    for (i, sport) in ["Outdoor", "Indoor", "XC"].iter().enumerate() {
        add(
            &format!("{sport} IDs"),
            c.people
                .values()
                .filter(|p| p.sources.get(i).is_some_and(Option::is_some))
                .count(),
            "Observed in this sport, all included classes. Sports overlap.",
        );
        add(
            &format!("{sport} class {year}"),
            c.people
                .iter()
                .filter(|(id, p)| {
                    !c.other.contains(*id)
                        && p.sources
                            .get(i)
                            .is_some_and(|s| s.as_ref().is_some_and(|v| v.dated))
                })
                .count(),
            "Class evidence in this sport. Sports overlap.",
        );
        for kind in ["Ranking", "Race", "Roster", "School records"] {
            add(
                &format!("{sport} {kind} pages"),
                c.pages
                    .values()
                    .filter(|(d, _, k)| d == sport && k == kind)
                    .count(),
                "Distinct saved URLs, no completeness implied.",
            );
        }
    }
}
type Grid = Vec<Vec<String>>;
fn write_tables(
    book: &mut Workbook,
    c: &Catalog,
    totals: &[Vec<String>],
    seasons: &[Vec<String>],
    coverage: &[Vec<String>],
    marks: &[Grid],
) -> Result<Grid> {
    excel::sheet(
        book,
        "Coverage",
        &[36, 16, 116],
        totals.iter().map(Vec::as_slice),
    )?;
    let mut sources = vec![vec![
        "Discipline".into(),
        "Season".into(),
        "Kind".into(),
        "Saved URL".into(),
    ]];
    sources.extend(c.pages.iter().map(|(url, (sport, season, kind))| {
        vec![sport.clone(), season.to_string(), kind.clone(), url.clone()]
    }));
    excel::sheet(
        book,
        "Sources",
        &[20, 15, 26, 115],
        sources.iter().map(Vec::as_slice),
    )?;
    excel::sheet(
        book,
        "Seasons",
        &[15, 15, 24, 20, 50],
        seasons.iter().map(Vec::as_slice),
    )?;
    excel::sheet(
        book,
        "Event coverage",
        &super::evidence::WIDTHS,
        coverage.iter().map(Vec::as_slice),
    )?;
    for (i, table) in marks.iter().enumerate() {
        excel::sheet(
            book,
            &format!("Marks {}", i.saturating_add(1)),
            &[20, 16, 15, 14, 14, 54, 24, 100, 72],
            table.iter().map(Vec::as_slice),
        )?;
    }

    Ok(sources)
}
