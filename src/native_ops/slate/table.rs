use anyhow::{Context, Result};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;

use super::{Report, Slate};

pub(super) fn write(output: &Path, report: &Report, slate: &Slate) -> Result<()> {
    let mut temporary = tempfile::NamedTempFile::new_in(output)?;
    let mut csv = csv::Writer::from_writer(temporary.as_file_mut());
    csv.write_record([
        "Slate row",
        "Athlete",
        "School",
        "State",
        "Slate sport blank",
        "Source types",
        "Observations",
        "Example meet",
        "Example event",
        "Example result URL",
    ])?;
    report
        .matches
        .iter()
        .try_for_each(|(index, rows)| -> Result<()> {
            let sample = rows
                .iter()
                .find(|row| row.evidence == "Official results")
                .or_else(|| rows.first())
                .context("empty matched record")?;
            let select = |confirmed: bool| {
                rows.iter()
                    .filter(move |row| {
                        !row.state.is_empty() && (!confirmed || row.evidence == "Official results")
                    })
                    .map(|row| row.state.as_str())
                    .collect::<BTreeSet<_>>()
            };
            let confirmed = select(true);
            let states = if confirmed.is_empty() {
                select(false)
            } else {
                confirmed
            };
            let states = states.into_iter().collect::<Vec<_>>().join(", ");
            let providers = rows
                .iter()
                .map(|row| row.evidence)
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            let record = [
                Cow::Owned(index.to_string()),
                cell(&sample.name),
                cell(&sample.school),
                cell(&states),
                Cow::Borrowed(if slate.blank_sport.contains(index) {
                    "Yes"
                } else {
                    "No"
                }),
                cell(&providers),
                Cow::Owned(rows.len().to_string()),
                cell(sample.meet.as_deref().map_or("", |value| value)),
                cell(&sample.event),
                cell(&sample.source_url),
            ];
            csv.write_record(record.iter().map(|value| value.as_bytes()))?;
            Ok(())
        })?;
    csv.flush()?;
    drop(csv);
    temporary.as_file().sync_all()?;
    temporary.persist(output.join("slate-matches.csv"))?;
    Ok(())
}

fn cell(value: &str) -> Cow<'_, str> {
    if value.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        Cow::Owned(format!("'{value}"))
    } else {
        Cow::Borrowed(value)
    }
}
