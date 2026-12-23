use super::{Args, HEAD, Index, Row, STATUSES};
use anyhow::{Context, Result, ensure};
use calamine::{Data, Reader, Xlsx};
use rust_xlsxwriter::{Format, Workbook};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};
use tempfile::NamedTempFile;

type Grid = Vec<Vec<String>>;
type Counts = BTreeMap<String, usize>;

fn count(map: &mut Counts, label: &str) {
    let n = map.entry(label.to_owned()).or_default();
    *n = n.saturating_add(1);
}
fn values(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| (*s).to_owned()).collect()
}
fn breakdown(label: &str, rows: &[Row], previous: bool) -> Grid {
    let mut matrix = BTreeMap::<String, Counts>::new();
    for [
        _,
        _,
        _,
        state,
        status,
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
        prior,
        ..,
    ] in rows
    {
        let key = if previous { prior } else { state };
        count(
            matrix
                .entry(if key.is_empty() {
                    "Unresolved".into()
                } else {
                    key.clone()
                })
                .or_default(),
            status,
        );
    }
    let [a, b, c, d] = STATUSES;
    let mut table = vec![values(&[label, "Rows", a, b, c, d])];
    table.extend(matrix.into_iter().map(|(key, counts)| {
        let mut line = vec![key, counts.values().sum::<usize>().to_string()];
        line.extend(STATUSES.map(|s| counts.get(s).map_or(0, |n| *n).to_string()));
        line
    }));
    table
}

fn append_audit_summary(grid: &mut Grid, summary: &Value) {
    [
        (
            "Archive entries missing team ID",
            "/audit/archive_missing/entries",
            "Team ID absent from the directory. These entries cannot confirm identity.",
        ),
        (
            "Distinct athlete IDs affected",
            "/audit/archive_missing/athlete_ids",
            "An athlete can appear in multiple ranking entries.",
        ),
        (
            "Distinct missing team IDs",
            "/audit/archive_missing/team_ids",
            "Counts teams, not athletes.",
        ),
        (
            "Additional browser entries",
            "/audit/browser_missing/entries",
            "Additional track ranking entries with no team directory record.",
        ),
        (
            "Listed team but unresolved school",
            "/audit/directory_unresolved/entries",
            "Entries excluded from track identity confirmation.",
        ),
        (
            "Supported by other evidence",
            "/audit/confirmed_overlap",
            "Currently matched IDs with another occurrence under a team missing from the original directory.",
        ),
        (
            "Track rosters",
            "/track_rosters",
            "Archived school rosters.",
        ),
        (
            "Track school records",
            "/track_school_results",
            "Archived team record pages.",
        ),
        ("Track profiles", "/track_bios", "Saved athlete bios."),
        ("XC races", "/xc_cached_sources", "Race sources in the prior school audit. The inventory also lists empty and incomplete captures."),
    ]
    .into_iter()
    .filter_map(|(name, path, note)| {
        summary
            .pointer(path)
            .map(|v| vec![name.into(), v.to_string(), note.into()])
    })
    .for_each(|row| grid.push(row));
}

fn coverage(rows: &[Row], idx: &Index, summary: &Value, digest: &str) -> Grid {
    let counts = sport_counts(rows);
    let mut grid = vec![
        values(&["Measure", "Count", "Scope"]),
        vec![
            "Slate rows".into(),
            rows.len().to_string(),
            "One row per input. The source ID is the Excel row on Export.".into(),
        ],
    ];
    grid.extend(counts.into_iter().map(|(name, n)| {
        let note = if name == super::PARTIAL {
            "Coverage is partial. Other sources may contain results."
        } else if name == "not searched" {
            "No usable school-specific search for this row."
        } else if name == "ambiguous" {
            "Candidate identity or class needs review."
        } else if name == "matched" {
            "Name, school, state and graduation class corroborated."
        } else {
            "Saved sources only. Coverage may be limited to one event."
        };
        vec![name, n.to_string(), note.into()]
    }));
    grid.push(vec![
        "Source SHA-256".into(),
        String::new(),
        digest.to_owned(),
    ]);
    grid.push(vec![
        "Ranking pages".into(),
        idx.pages
            .values()
            .map(BTreeSet::len)
            .sum::<usize>()
            .to_string(),
        "Saved ranking lists by grade, event and sport. No live requests.".into(),
    ]);
    append_audit_summary(&mut grid, summary);
    for discipline in ["XC", "Indoor", "Outdoor"] {
        let n = idx
            .inventory
            .pages
            .values()
            .filter(|(s, _, kind)| s == discipline && kind == "Ranking")
            .count();
        grid.push(vec![
            format!("{discipline} ranking pages"),
            n.to_string(),
            "Distinct ranking URLs in current captures.".into(),
        ]);
    }
    grid
}

fn checkpoints(idx: &Index) -> Grid {
    let mut table = vec![values(&[
        "Ranking list",
        "Pages saved",
        "First page saved",
        "Last page saved",
        "Gaps within range",
    ])];
    table.extend(idx.pages.iter().map(|(url, pages)| {
        let first = pages.first().copied().map_or(0, |n| n);
        let last = pages.last().copied().map_or(0, |n| n);
        let total = last.saturating_sub(first).saturating_add(1);
        vec![
            url.clone(),
            pages.len().to_string(),
            first.to_string(),
            last.to_string(),
            total
                .saturating_sub(u64::try_from(pages.len()).map_or(0, |n| n))
                .to_string(),
        ]
    }));
    table
}

pub(super) fn sheet<'a>(
    book: &mut Workbook,
    title: &str,
    widths: &[u16],
    data: impl Iterator<Item = &'a [String]>,
) -> Result<()> {
    let mut ws = book.new_worksheet_with_constant_memory()?;
    ws.set_name(title)?
        .set_freeze_panes(1, if title == "Results" { 2 } else { 0 })?
        .set_row_height(0, 34)?;
    let heading = Format::new()
        .set_background_color(0x0020_415D)
        .set_font_color(0x00FF_FFFF)
        .set_bold()
        .set_text_wrap();
    widths
        .iter()
        .enumerate()
        .try_for_each(|(i, w)| -> Result<()> {
            ws.set_column_width(u16::try_from(i)?, f64::from(*w))?;
            Ok(())
        })?;
    let mut end = 0;
    data.enumerate().try_for_each(|(i, line)| -> Result<()> {
        ensure!(line.len() == widths.len(), "Column count changed");
        let y = u32::try_from(i)?;
        end = y;
        line.iter()
            .enumerate()
            .try_for_each(|(j, v)| -> Result<()> {
                let x = u16::try_from(j)?;
                let numeric = match title {
                    "Results" => x == 0,
                    "Coverage" => x == 1,
                    name if name.starts_with("Athletes ")
                        || name.starts_with("Other classes ")
                        || name.starts_with("Review ")
                        || name == "Sources"
                        || name == "Seasons"
                        || name == "Event coverage"
                        || name.starts_with("Marks ") =>
                    {
                        false
                    }
                    _ => x > 0,
                };
                if y == 0 {
                    ws.write_string_with_format(y, x, v, &heading)?;
                } else if !v.is_empty() && numeric {
                    ws.write_number(y, x, v.parse::<u32>()?)?;
                } else if !v.is_empty() {
                    ws.write_string(y, x, v)?;
                }
                Ok(())
            })
    })?;
    ws.autofilter(0, 0, end, u16::try_from(widths.len().saturating_sub(1))?)?;
    book.push_worksheet(ws);
    Ok(())
}

fn verify(path: &Path, rows: &[Row], tables: &[(&str, Grid, &[u16])]) -> Result<()> {
    let mut book: Xlsx<_> = calamine::open_workbook(path)?;
    ensure!(
        book.sheet_names().len() == tables.len().saturating_add(1),
        "Sheet count mismatch"
    );
    let data = book.worksheet_range("Results")?;
    ensure!(
        data.height() == rows.len().saturating_add(1) && data.width() == HEAD.len(),
        "Result size mismatch"
    );
    data.rows()
        .skip(1)
        .zip(rows)
        .enumerate()
        .try_for_each(|(i, (saved, expected))| {
            ensure!(
                same(saved, expected),
                "Workbook differs at Excel row {}",
                i.saturating_add(2)
            );
            Ok::<_, anyhow::Error>(())
        })?;
    drop(data);
    tables.iter().try_for_each(|(title, table, _)| {
        let view = book.worksheet_range(title)?;
        ensure!(
            view.height() == table.len()
                && view.rows().zip(table).all(|(line, want)| same(line, want)),
            "Summary mismatch in {title}"
        );
        Ok(())
    })
}
pub(super) fn same(saved: &[Data], expected: &[String]) -> bool {
    expected
        .iter()
        .enumerate()
        .all(|(i, want)| match saved.get(i) {
            None | Some(Data::Empty) => want.is_empty(),
            Some(Data::String(s)) => s == want,
            Some(v) => v.to_string() == *want,
        })
}

pub(super) fn publish(
    args: &Args,
    rows: &[Row],
    idx: &Index,
    summary: &Value,
    digest: &str,
) -> Result<()> {
    let parent = args
        .output
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .map_or_else(|| Path::new("."), |p| p);
    let mut tmp = NamedTempFile::new_in(parent)?;
    let mut book = Workbook::new();
    let heads = HEAD.map(str::to_owned);
    sheet(
        &mut book,
        "Results",
        &[
            16, 26, 37, 10, 43, 62, 62, 30, 38, 74, 86, 25, 14, 108, 48, 82, 34, 82, 88, 43, 70,
            85, 38, 85, 16, 82, 95, 82, 95, 65, 88, 50,
        ],
        std::iter::once(heads.as_slice()).chain(rows.iter().map(<[String; 32]>::as_slice)),
    )?;
    let mut tables: Vec<(&str, Grid, &[u16])> = vec![
        (
            "Coverage",
            coverage(rows, idx, summary, digest),
            &[45, 15, 112],
        ),
        (
            "By state",
            breakdown("State", rows, false),
            &[24, 15, 15, 15, 43, 18],
        ),
        (
            "Ranking checkpoints",
            checkpoints(idx),
            &[105, 18, 18, 18, 22],
        ),
    ];
    tables.push((
        "Event coverage",
        idx.evidence.coverage(),
        &[15, 16, 12, 14, 22, 48, 18, 18, 18, 18],
    ));
    if args.reviewed.is_some() {
        tables.push((
            "Status changes",
            breakdown("Previous status", rows, true),
            &[43, 16, 16, 16, 43, 18],
        ));
    }
    tables.iter().try_for_each(|(name, table, widths)| {
        sheet(&mut book, name, widths, table.iter().map(Vec::as_slice))
    })?;
    book.save_to_writer(tmp.as_file_mut())?;
    drop(book);
    tmp.as_file().sync_all()?;
    verify(tmp.path(), rows, &tables)?;
    tmp.persist_noclobber(&args.output)
        .context("Publish new results only")?;
    println!(
        "{}",
        serde_json::to_string(&tables.first().context("Missing totals")?.1)?
    );
    Ok(())
}

fn sport_counts(rows: &[Row]) -> Counts {
    let mut counts: Counts = STATUSES.into_iter().map(|s| (s.to_owned(), 0)).collect();
    for [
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
        _,
        _,
        _,
        ts,
        _,
        cs,
        ..,
    ] in rows
    {
        count(&mut counts, status);
        if !ts.is_empty() {
            count(&mut counts, "Track sources checked");
        }
        if !cs.is_empty() {
            count(&mut counts, "XC sources checked");
        }
        if !ts.is_empty() && !cs.is_empty() {
            count(&mut counts, "Both sports checked");
        }
        if status == "matched" {
            count(
                &mut counts,
                if tf.is_empty() {
                    "XC only"
                } else if xc.is_empty() {
                    "Track only"
                } else {
                    "Both sports matched"
                },
            );
        }
    }
    counts
}
