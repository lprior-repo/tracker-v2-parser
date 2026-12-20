use super::{Index, Row, inventory, public_name};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub(super) const DIVISIONS: &str =
    include_str!("../../../../config/runs/athletic-us-hs-divisions.json");
pub(super) const WIDTHS: [u16; 10] = [15, 16, 12, 14, 22, 48, 18, 18, 18, 18];

#[derive(Default)]
struct Counts {
    ids: BTreeSet<u64>,
    urls: BTreeSet<String>,
    entries: usize,
    marks: usize,
}
#[derive(Default)]
pub(super) struct Evidence {
    cells: BTreeMap<[String; 6], Counts>,
    events: BTreeMap<u64, BTreeSet<String>>,
    values: BTreeMap<u64, BTreeSet<String>>,
    pub(super) marks: BTreeMap<(u64, String), Vec<String>>,
    pub(super) issues: usize,
}
#[derive(Clone, Copy)]
pub(super) struct Entry<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub state: &'a str,
    pub sport: &'a str,
    pub season: i32,
    pub sex: &'a str,
    pub event: &'a str,
    pub mark: &'a str,
    pub result: &'a str,
    pub url: &'a str,
}
fn group(sport: &str, event: &str) -> &'static str {
    if event.starts_with("School ") || event == "Roster" || event == "Bio" {
        return "Event unknown";
    }
    if sport == "XC" {
        return "Cross country";
    }
    let s = event.to_ascii_lowercase();
    if ["shot", "discus", "javelin", "hammer", "throw"]
        .iter()
        .any(|x| s.contains(x))
    {
        return "Throws";
    }
    if s.contains("jump") || s.contains("vault") {
        return "Jumps";
    }
    if s.contains("hurdle") {
        return "Hurdles";
    }
    if s.contains("relay") || s.contains('x') {
        return "Relays";
    }
    if s.contains("athlon") {
        return "Combined events";
    }
    match s.split_whitespace().next() {
        Some("55" | "60" | "100" | "200" | "300" | "400" | "60m" | "100m") => "Sprints",
        Some(
            "800" | "1500" | "1600" | "1,500" | "1,600" | "1" | "mile" | "one" | "800m" | "1500m"
            | "1600m" | "1mile",
        ) => "Middle distance",
        _ => "Other",
    }
}
impl Evidence {
    pub(super) fn add(&mut self, e: Entry<'_>) {
        let Ok(id) = e.id.parse::<u64>() else {
            self.issues = self.issues.saturating_add(1);
            return;
        };
        if id == 0 || !public_name(e.name) {
            self.issues = self.issues.saturating_add(1);
            return;
        }
        let category = group(e.sport, e.event);
        let state = if e.state.is_empty() {
            "Unknown"
        } else {
            e.state
        };
        let year = e.season.to_string();
        let key = [state, e.sport, &year, e.sex, category, e.event].map(str::to_owned);
        let bucket = self.cells.entry(key).or_default();
        bucket.ids.insert(id);
        if !bucket.urls.contains(e.url) {
            bucket.urls.insert(e.url.into());
        }
        bucket.entries = bucket.entries.saturating_add(1);
        if category == "Event unknown" {
            return;
        }
        self.events
            .entry(id)
            .or_default()
            .insert(format!("{category} · {} {}", e.sport, e.event));
        if e.mark.is_empty() {
            return;
        }
        let result = if e.result.starts_with("https://www.athletic.net/result/") {
            e.result
        } else {
            ""
        };
        let identity = if result.is_empty() { e.url } else { result };
        let record = vec![
            e.id.into(),
            state.into(),
            e.sport.into(),
            year,
            e.sex.into(),
            e.event.into(),
            e.mark.into(),
            e.url.into(),
            result.into(),
        ];
        let saved = self
            .marks
            .entry((id, identity.to_owned()))
            .or_insert_with(|| record.clone());
        if saved.get(6) != record.get(6) {
            self.issues = self.issues.saturating_add(1);
            return;
        }
        bucket.marks = bucket.marks.saturating_add(1);
        self.values
            .entry(id)
            .or_default()
            .insert(format!("{} {} {} · {}", e.season, e.sport, e.event, e.mark));
    }
    pub(super) fn coverage(&self) -> Vec<Vec<String>> {
        let header = [
            "State",
            "Sport",
            "Season",
            "Division",
            "Event group",
            "Event or source",
            "Source URLs",
            "Observations",
            "Distinct IDs",
            "With mark",
        ]
        .map(str::to_owned)
        .to_vec();
        std::iter::once(header)
            .chain(self.cells.iter().map(|(k, v)| {
                let mut row = k.to_vec();
                row.extend([v.urls.len(), v.entries, v.ids.len(), v.marks].map(|n| n.to_string()));
                row
            }))
            .collect()
    }
    pub(super) fn seasons(&self) -> Result<Vec<Vec<String>>> {
        let list: Vec<Value> = serde_json::from_str(DIVISIONS)?;
        let mut rows = vec![
            [
                "Sport",
                "Season",
                "US HS division ID",
                "Ranking URLs",
                "Discovery status",
            ]
            .map(str::to_owned)
            .to_vec(),
        ];
        list.iter().try_for_each(|v| -> Result<()> {
            let sport = v
                .get("sport")
                .and_then(Value::as_str)
                .context("Sport required")?;
            let year = v.get("season").context("Season required")?.to_string();
            let division = v.get("division").context("Division required")?.to_string();
            let n = self
                .cells
                .iter()
                .filter(|([_, s, y, ..], _)| s == sport && y == &year)
                .flat_map(|(_, c)| c.urls.iter())
                .filter(|u| u.contains("/rankings/list/"))
                .collect::<BTreeSet<_>>()
                .len();
            rows.push(vec![
                sport.into(),
                year,
                division,
                n.to_string(),
                if n == 0 {
                    "Menu only. Results not verified."
                } else {
                    "Partial ranking evidence"
                }
                .into(),
            ]);
            Ok(())
        })?;
        Ok(rows)
    }
    pub(super) fn mark_tables(&self) -> Vec<Vec<Vec<String>>> {
        let values = self.marks.values().collect::<Vec<_>>();
        values
            .chunks(100_000)
            .map(|chunk| {
                let heads = [
                    "Athlete ID",
                    "State",
                    "Sport",
                    "Season",
                    "Division",
                    "Event",
                    "Mark",
                    "Source",
                    "Result",
                ]
                .map(str::to_owned)
                .to_vec();
                std::iter::once(heads)
                    .chain(chunk.iter().map(|r| (*r).clone()))
                    .collect()
            })
            .collect()
    }
}
fn summary(items: Option<&BTreeSet<String>>) -> String {
    items.map_or_else(String::new, |s| {
        s.iter().map(String::as_str).collect::<Vec<_>>().join(" | ")
    })
}
pub(super) fn enrich(rows: &mut [Row], idx: &Index, year: i32) -> Result<()> {
    rows.iter_mut().try_for_each(|r| -> Result<()> {
        let aid = inventory::profile(r).and_then(|s| s.parse::<u64>().ok());
        let profile = inventory::profile(r).and_then(|s| idx.inventory.people.get(s));
        let [
            _,
            _,
            _,
            _,
            status,
            tf,
            xc,
            sport,
            _,
            description,
            link,
            scope,
            _,
            _,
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
            class,
            indoor,
            iu,
            outdoor,
            ou,
            events,
            marks,
            flag,
        ] = r;
        *class = year.to_string();
        if status == "ambiguous" {
            *flag = "Review identity or class before use".into();
        }
        if status == "not searched" {
            *flag = "School coverage missing".into();
        }
        if status != "matched" {
            return Ok(());
        }
        let id = aid.context("Missing linked ID")?;
        let p = profile.context("Missing public profile")?;
        let [out, inside, cross] = &p.sources;
        for (source, detail, url) in [(out, outdoor, ou), (inside, indoor, iu)] {
            if let Some(v) = source {
                detail.clone_from(&v.detail);
                url.clone_from(&v.url);
            }
        }
        if let Some(v) = cross.as_ref().filter(|v| v.dated) {
            if xc.is_empty() {
                *xc = format!("https://www.athletic.net/athlete/{id}/cross-country");
            }
            ce.clone_from(&v.detail);
            cu.clone_from(&v.url);
            if cs.is_empty() {
                cs.clone_from(&v.url);
                *cc = "Partial".into();
            }
        }
        if let Some(v) = [out, inside].into_iter().flatten().find(|v| v.dated) {
            if tf.is_empty() {
                *tf = format!("https://www.athletic.net/athlete/{id}/track-and-field");
                te.clone_from(&v.detail);
                tu.clone_from(&v.url);
            }
            if ts.is_empty() {
                ts.clone_from(&v.url);
                *tc = "Partial".into();
            }
        }
        *sport = super::scope_label(!tf.is_empty(), !xc.is_empty()).into();
        *scope = super::scope_label(!ts.is_empty(), !cs.is_empty()).into();
        *description = super::joined(te, ce);
        *link = super::joined(tu, cu);
        *events = summary(idx.evidence.events.get(&id));
        *marks = summary(idx.evidence.values.get(&id));
        ensure!(
            marks.chars().count() < 32767 && events.chars().count() < 32767,
            "Excel cell limit exceeded"
        );
        Ok(())
    })
}
