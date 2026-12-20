use calamine::{Reader, open_workbook_auto};
use rust_xlsxwriter::Workbook;
use serde_json::json;
use std::process::Command;

#[test]
fn slate_includes_unsearched_partial_and_ambiguous_rows() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let src = root.path().join("slate.xlsx");
    let dest = root.path().join("results.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet().set_name("Export")?;
    sheet.write_row(
        0,
        0,
        [
            "Person First",
            "Person Last",
            "Schools Name",
            "Address Mailing / Permanent Region",
        ],
    )?;
    for (i, name) in ["Sam", "Alex", "Taylor", "Lee", "Lee", "Pat"]
        .iter()
        .enumerate()
    {
        let school = if *name == "Taylor" {
            "Other HS"
        } else {
            "East HS"
        };
        sheet.write_row(u32::try_from(i + 1)?, 0, [*name, "Test", school, "WI"])?;
    }
    book.save(&src)?;
    let original = std::fs::read(&src)?;
    let page = json!({"year":2026,"grade":11,"sport":"XC","page":1,
        "heading":"2026 High School Cross Country Performance List | 5,000 Meters",
        "url":"https://www.athletic.net/CrossCountry/rankings/list/1/f/5000?grades=11",
        "rows":[["Sam Test","110","1","East","WI"],["Lee Test","111","1","East","WI"],
        ["Pat Test","112","1","East","WI"],["Pat Test","113","1","East","WI"]]});
    std::fs::write(
        root.path().join("slate-browser-rankings.ndjson"),
        page.to_string(),
    )?;
    let run = || {
        Command::new(env!("CARGO_BIN_EXE_native-ops"))
            .arg("slate-athletic")
            .arg("--workbook")
            .arg(&src)
            .arg("--captures")
            .arg(root.path())
            .args(["--graduation-year", "2028", "--output"])
            .arg(&dest)
            .output()
    };
    let output = run()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let data = open_workbook_auto(&dest)?.worksheet_range("Results")?;
    assert_eq!(data.height(), 7);
    assert_eq!(
        data.rows()
            .skip(1)
            .map(|r| r[4].to_string())
            .collect::<Vec<_>>(),
        [
            "matched",
            "No match in checked sources (partial)",
            "not searched",
            "ambiguous",
            "ambiguous",
            "ambiguous"
        ]
    );
    assert_eq!(
        data[(1, 6)].to_string(),
        "https://www.athletic.net/athlete/110/cross-country"
    );
    assert_eq!(data[(1, 14)].to_string(), "Not searched");
    assert!(!run()?.status.success());
    assert_eq!(std::fs::read(&src)?, original);
    Ok(())
}

#[test]
fn future_collection_is_serial_bounded_and_athletic_only() -> anyhow::Result<()> {
    use track_scrapper_v2::{config::Config, model::Source};
    let cfg = Config::parse(include_str!("../config/runs/slate-athletic-2028.toml"))?;
    assert_eq!(cfg.enabled_sources(), [Source::AthleticNet]);
    assert_eq!(cfg.states.len(), 51);
    for state in ["AK", "HI", "DC"] {
        assert!(cfg.states.contains(&state.to_owned()));
    }
    assert_eq!(cfg.limits.concurrency, 1);
    assert_eq!(cfg.limits.max_attempts, 1);
    assert!(cfg.limits.requests_per_second <= 0.1);
    assert_eq!(cfg.graduation_years, [2028]);
    Ok(())
}

#[test]
fn mixed_sources_require_compatible_class_and_school() -> anyhow::Result<()> {
    let root = tempfile::tempdir()?;
    let src = root.path().join("members.xlsx");
    let dest = root.path().join("comparison.xlsx");
    let mut book = Workbook::new();
    let sheet = book.add_worksheet().set_name("Export")?;
    sheet.write_row(
        0,
        0,
        [
            "Person First",
            "Person Last",
            "Schools Name",
            "Address Mailing / Permanent Region",
        ],
    )?;
    sheet.write_row(1, 0, ["Nora", "Test", "North High School", "IA"])?;
    sheet.write_row(2, 0, ["Chris", "Test", "South High School", "IA"])?;
    sheet.write_row(3, 0, ["Lee", "Test", "West", "IA"])?;
    sheet.write_row(4, 0, ["Rae", "Test", "Hill", "IA"])?;
    book.save(&src)?;
    let pages = [
        json!({"year":2026,"grade":11,"sport":"XC","page":1,"heading":"2026 High School Cross Country Performance List | 5,000 Meters",
            "url":"https://www.athletic.net/CrossCountry/rankings/list/5/f/5000?grades=11",
            "rows":[["Nora Test","230","2","North","IA"],["Chris Test","234","4","South","IL"],["Rae Test","235","7","Hill","IA"]]}),
        json!({"year":2026,"grade":10,"sport":"Track & field","page":1,"heading":"2026 High School Track & Field Performance List | 100 Meters",
            "url":"https://www.athletic.net/TrackAndField/rankings/list/7/f/100m?grades=10",
            "rows":[["Nora Test","230","2","North","IA"],["***","231","5","West","IA"],["Rae Test","236","7","Hill","IA"]]}),
        json!({"year":2026,"grade":9,"sport":"Track & field","page":1,"heading":"2026 High School Track & Field Performance List | 100 Meters",
            "url":"https://www.athletic.net/TrackAndField/rankings/list/7/m/100m?grades=9",
            "rows":[["Lee Test","237","5","West","IA"]]}),
    ];
    std::fs::write(
        root.path().join("slate-browser-rankings.ndjson"),
        pages.map(|p| p.to_string()).join("\n"),
    )?;
    let result = Command::new(env!("CARGO_BIN_EXE_native-ops"))
        .arg("slate-athletic")
        .arg("--workbook")
        .arg(&src)
        .arg("--captures")
        .arg(root.path())
        .args(["--graduation-year", "2028", "--output"])
        .arg(&dest)
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let data = open_workbook_auto(&dest)?.worksheet_range("Results")?;
    assert_eq!(data[(1, 7)].to_string(), "Track & field + XC");
    assert_eq!(
        data.rows()
            .skip(1)
            .map(|r| r[4].to_string())
            .collect::<Vec<_>>(),
        ["matched", "not searched", "not searched", "ambiguous"]
    );
    assert!(data[(1, 21)].to_string().contains("grades=10"));
    assert!(data[(1, 23)].to_string().contains("grades=11"));
    assert!(data[(4, 12)].to_string().is_empty());
    Ok(())
}

#[test]
fn given_multiple_seasons_when_rates_or_attempts_are_excessive_then_refuse_to_start() {
    use track_scrapper_v2::config::Config;
    let raw = include_str!("../config/runs/slate-athletic-2028.toml");
    for (key, v) in [
        ("0.08", "1.1"),
        ("max_attempts = 1", "max_attempts = 2"),
        ("concurrency = 1", "concurrency = 2"),
    ] {
        assert!(Config::parse(&raw.replace(key, v)).is_err());
    }
}

#[test]
fn given_an_all_class_archive_when_exported_then_separate_sports_and_only_match_the_requested_class()
-> anyhow::Result<()> {
    let t = tempfile::tempdir()?;
    let dir = t.path();
    let source = dir.join("source.xlsx");
    let mut book = Workbook::new();
    let ws = book.add_worksheet().set_name("Export")?;
    ws.write_row(
        0,
        0,
        [
            "Person First",
            "Person Last",
            "Schools Name",
            "Address Mailing / Permanent Region",
        ],
    )?;
    ws.write_row(1, 0, ["Chris", "Test", "North HS", "IA"])?;
    ws.write_row(2, 0, ["Lee", "Test", "North HS", "IA"])?;
    book.save(&source)?;
    let rows = [
        json!({"year":2026,"grade":10,"sport":"Track & field","page":1,"heading":"2026 High School Indoor Track & Field Performance List","url":"https://www.athletic.net/TrackAndField/rankings/list/23/m/60m?grades=10","marks":[["1","7.53","/result/abc","10","Dec 02","Winter"]],"rows":[["Chris Test","1","10","North","IA"]]}),
        json!({"year":2025,"grade":9,"sport":"Track & field","page":1,"heading":"2025 Outdoor Track & Field","url":"https://www.athletic.net/TrackAndField/rankings/list/4/m/100m?grades=9","rows":[["Chris Test","1","10","North","IA"]]}),
        json!({"year":2026,"grade":11,"sport":"XC","page":1,"heading":"2026 High School XC","url":"https://www.athletic.net/CrossCountry/rankings/list/9/m/5000?grades=11","rows":[["Chris Test","1","10","North","IA"]]}),
        json!({"year":2025,"grade":11,"sport":"XC","page":1,"heading":"2025 High School XC","url":"https://www.athletic.net/CrossCountry/rankings/list/10/m/5000?grades=11","rows":[["Lee Test","2","10","North","IA"]]}),
    ];
    std::fs::write(
        dir.join("slate-browser-rankings.ndjson"),
        rows.map(|p| p.to_string()).join("\n"),
    )?;
    let output = Command::new(env!("CARGO_BIN_EXE_native-ops"))
        .current_dir(dir)
        .args([
            "slate-athletic",
            "--workbook",
            "source.xlsx",
            "--captures",
            ".",
            "--graduation-year",
            "2028",
            "--inventory",
            "inventory.xlsx",
            "--output",
            "out.xlsx",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut inventory = open_workbook_auto(dir.join("inventory.xlsx"))?;
    let main = inventory.worksheet_range("Athletes 1")?;
    assert_eq!(main.height(), 2);
    assert_eq!(inventory.worksheet_range("Seasons")?.height(), 71);
    assert_eq!(
        inventory.worksheet_range("Marks 1")?[(1, 6)].to_string(),
        "7.53"
    );
    assert_eq!(main[(1, 7)].to_string(), "2");
    for (col, label) in [(8, "Outdoor"), (10, "Indoor"), (12, "XC")] {
        assert!(main[(1, col)].to_string().contains(label));
    }
    let other = inventory.worksheet_range("Other classes 1")?;
    assert_eq!(other[(1, 5)].to_string(), "2027");
    assert!(other[(1, 7)].to_string().is_empty());
    let slate = open_workbook_auto(dir.join("out.xlsx"))?.worksheet_range("Results")?;
    assert_eq!(slate[(1, 24)].to_string(), "2028");
    assert!(slate[(1, 25)].to_string().contains("Indoor"));
    assert!(slate[(1, 27)].to_string().contains("Outdoor"));
    assert!(slate[(1, 29)].to_string().contains("Sprints"));
    assert!(slate[(1, 30)].to_string().contains("7.53"));
    assert!(slate[(2, 30)].to_string().is_empty());
    assert_eq!(
        slate[(2, 4)].to_string(),
        "No match in checked sources (partial)"
    );
    Ok(())
}

#[test]
fn given_missing_teams_masked_names_and_class_conflicts_when_processing_then_withhold_identity()
-> anyhow::Result<()> {
    let temp = tempfile::tempdir()?;
    let root = temp.path();
    let mut book = Workbook::new();
    let ws = book.add_worksheet().set_name("Export")?;
    ws.write_row(
        0,
        0,
        [
            "Person First",
            "Person Last",
            "Schools Name",
            "Address Mailing / Permanent Region",
        ],
    )?;
    ws.write_row(1, 0, ["Lee", "Test", "North HS", "IA"])?;
    ws.write_row(2, 0, ["Pat", "Test", "North HS", "IA"])?;
    book.save(root.join("source.xlsx"))?;
    let pages = [
        json!({"year":2026,"grade":11,"sport":"XC","page":1,"heading":"2026 High School XC","url":"https://www.athletic.net/CrossCountry/rankings/list/9/m/5000?grades=11","rows":[["Lee Test","1","10","North","IA"],["Pat Test","2","","North","IA"],["***","3","10","North","IA"]]}),
        json!({"year":2025,"grade":11,"sport":"XC","page":1,"heading":"2025 High School XC","url":"https://www.athletic.net/CrossCountry/rankings/list/10/m/5000?grades=11","rows":[["Lee Test","1","10","North","IA"]]}),
    ];
    std::fs::write(
        root.join("xc-batch-test.ndjson"),
        pages.map(|p| p.to_string()).join("\n"),
    )?;
    let result = Command::new(env!("CARGO_BIN_EXE_native-ops"))
        .current_dir(root)
        .args([
            "slate-athletic",
            "--workbook",
            "source.xlsx",
            "--captures",
            ".",
            "--graduation-year",
            "2028",
            "--inventory",
            "inventory.xlsx",
            "--output",
            "out.xlsx",
        ])
        .output()?;
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    let mut inventory = open_workbook_auto(root.join("inventory.xlsx"))?;
    let target = inventory.worksheet_range("Athletes 1")?;
    assert_eq!(target.height(), 2);
    assert_eq!(target[(1, 0)].to_string(), "2");
    assert!(target[(1, 6)].to_string().contains("No team ID"));
    let unresolved = inventory.worksheet_range("Review 1")?;
    assert_eq!(unresolved[(1, 5)].to_string(), "Conflicting grades");
    let result = open_workbook_auto(root.join("out.xlsx"))?.worksheet_range("Results")?;
    assert_eq!(result[(1, 4)].to_string(), "ambiguous");
    assert!(result[(1, 12)].to_string().is_empty());
    assert_ne!(result[(2, 4)].to_string(), "matched");
    Ok(())
}

#[test]
fn given_multiple_seasons_when_inventory_config_is_loaded_then_all_high_school_classes_are_in_scope()
-> anyhow::Result<()> {
    use track_scrapper_v2::config::Config;
    let config = Config::parse(include_str!(
        "../config/runs/athletic-high-school-2025-2026.toml"
    ))?;
    assert_eq!(config.states.len(), 51);
    for season in config.athletic_seasons {
        for grade in 9..=12 {
            for offset in [12, 13] {
                assert!(config.graduation_years.contains(&(season + offset - grade)));
            }
        }
    }
    Ok(())
}

#[test]
fn given_2029_bulk_results_when_duplicates_and_invalid_records_exist_then_keep_one_mark_and_flag_bad_rows()
-> anyhow::Result<()> {
    let d = tempfile::tempdir()?;
    let mut book = Workbook::new();
    let ws = book.add_worksheet().set_name("Export")?;
    ws.write_row(
        0,
        0,
        [
            "Person First",
            "Person Last",
            "Schools Name",
            "Address Mailing / Permanent Region",
        ],
    )?;
    ws.write_row(1, 0, ["Taylor", "Example", "East HS", "WI"])?;
    book.save(d.path().join("source.xlsx"))?;
    let good = "321,Taylor Example,99,East,WI,Outdoor,2026,9,Girls,Long Jump,16-02,https://www.athletic.net/result/abcdef";
    std::fs::write(
        d.path().join("bulk.csv"),
        format!(
            "athlete_id,name,team_id,school,state,sport,season,grade,division,event,mark,result_url\n{good}\nshort,row\n{good}\n{}\n{}\n",
            good.replace("2026,9", "2026,15"),
            good.replace("athletic.net", "other.invalid")
        ),
    )?;
    let output = Command::new(env!("CARGO_BIN_EXE_native-ops"))
        .current_dir(d.path())
        .args([
            "slate-athletic",
            "--workbook",
            "source.xlsx",
            "--captures",
            ".",
            "--bulk-csv",
            "bulk.csv",
            "--graduation-year",
            "2029",
            "--inventory",
            "inventory.xlsx",
            "--output",
            "result.xlsx",
        ])
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let mut inv = open_workbook_auto(d.path().join("inventory.xlsx"))?;
    assert_eq!(inv.worksheet_range("Marks 1")?.height(), 2);
    let slate = open_workbook_auto(d.path().join("result.xlsx"))?.worksheet_range("Results")?;
    assert_eq!(slate[(1, 4)].to_string(), "matched");
    assert_eq!(slate[(1, 24)].to_string(), "2029");
    assert!(slate[(1, 29)].to_string().contains("Jumps"));
    assert!(slate[(1, 30)].to_string().contains("16-02"));
    assert!(String::from_utf8_lossy(&output.stderr).contains("3 rejected"));
    Ok(())
}
