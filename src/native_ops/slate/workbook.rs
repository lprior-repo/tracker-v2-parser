use anyhow::{Context, Result};
use calamine::{Data, DataType, Reader, open_workbook_auto};
use std::collections::{BTreeMap, BTreeSet};
use unicode_casefold::UnicodeCaseFold;
use unicode_normalization::UnicodeNormalization;

#[derive(Default)]
pub(super) struct Slate {
    pub(super) rows: usize,
    pub(super) by_identity: BTreeMap<(String, String), Vec<usize>>,
    pub(super) by_name: BTreeMap<String, Vec<usize>>,
    pub(super) blank_sport: BTreeSet<usize>,
}

pub(super) fn read(path: &std::path::Path) -> Result<Slate> {
    let mut book = open_workbook_auto(path).context("open Slate workbook read-only")?;
    let sheet = book
        .worksheet_range("Export")
        .context("read Slate Export sheet")?;
    let mut rows = sheet.rows().enumerate();
    let (_, header) = rows.next().context("Slate Export sheet has no header")?;
    let column = |name: &str| {
        header
            .iter()
            .position(|cell| cell.as_string().as_deref() == Some(name))
            .with_context(|| format!("Slate column {name} is absent"))
    };
    let [first, last, school, sport] = [
        column("Person First")?,
        column("Person Last")?,
        column("Schools Name")?,
        column("Sports Sport")?,
    ];
    Ok(rows.fold(Slate::default(), |mut slate, (offset, row)| {
        let number = offset.saturating_add(1);
        let cell = |index| {
            row.get(index)
                .and_then(Data::get_string)
                .map_or("", |value| value)
        };
        let name = key(&format!("{} {}", cell(first), cell(last)));
        slate.rows = slate.rows.saturating_add(1);
        if !name.is_empty() {
            let school = school_key(cell(school));
            slate.by_name.entry(name.clone()).or_default().push(number);
            if !school.is_empty() {
                slate
                    .by_identity
                    .entry((name, school))
                    .or_default()
                    .push(number);
            }
            if cell(sport).is_empty() {
                slate.blank_sport.insert(number);
            }
        }
        slate
    }))
}

fn key(value: &str) -> String {
    let folded = value.nfkc().case_fold().collect::<String>();
    folded
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

pub(super) fn athlete_key(value: &str) -> String {
    value.split_once(',').map_or_else(
        || key(value),
        |(last, first)| key(&format!("{first} {last}")),
    )
}

pub(super) fn school_key(value: &str) -> String {
    let value = key(value);
    [" senior high school", " senior hs", " high school", " hs"]
        .iter()
        .find_map(|suffix| value.strip_suffix(suffix))
        .map_or_else(|| value.clone(), str::to_owned)
}
