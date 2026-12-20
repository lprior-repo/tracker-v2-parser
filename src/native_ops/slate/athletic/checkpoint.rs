use super::evidence::Entry;
use super::{Args, Hit, Index, Member, Row, STATUSES, athlete_key, state_code};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
};
use url::Url;

fn lines(path: &Path, mut consume: impl FnMut(&Value) -> Result<()>) -> Result<()> {
    let file = fs::File::open(path)?;
    ensure!(
        file.metadata()?.len() <= 512_000_000,
        "Checkpoint too large"
    );
    BufReader::new(file)
        .lines()
        .enumerate()
        .try_for_each(|(i, line)| {
            let data = line?;
            if data.trim().is_empty() {
                return Ok(());
            }
            consume(&serde_json::from_str(&data)?)
                .with_context(|| format!("{} line {}", path.display(), i.saturating_add(1)))
        })
}
fn text(v: &Value) -> &str {
    v.as_str().map_or("", str::trim)
}
fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).map_or("", text)
}
fn list<'a>(v: &'a Value, k: &str) -> impl Iterator<Item = &'a Value> {
    v.get(k).and_then(Value::as_array).into_iter().flatten()
}
fn number(v: &Value, key: &str) -> Option<i32> {
    v.get(key)?.as_i64().and_then(|n| i32::try_from(n).ok())
}
fn athletic(url: &str) -> bool {
    url.starts_with("https://www.athletic.net/")
        && Url::parse(url).is_ok_and(|u| u.host_str() == Some("www.athletic.net"))
}
fn fields<const N: usize>(row: &Value) -> Result<[&str; N]> {
    let items = row.as_array().context("Missing result cells")?;
    ensure!(items.len() >= N, "Incomplete result");
    Ok(std::array::from_fn(|i| items.get(i).map_or("", text)))
}
type Teams = BTreeMap<String, BTreeSet<String>>;
fn directory(teams: &mut Teams, p: &Value) -> Result<()> {
    if let Some(state) = state_code(field(p, "state")) {
        list(p, "teams").try_for_each(|r| -> Result<()> {
            let [tid] = fields(r)?;
            teams
                .entry(tid.to_owned())
                .or_default()
                .insert(state.to_owned());
            Ok(())
        })?;
    }
    Ok(())
}
fn team_state<'a>(teams: &'a Teams, tid: &str) -> &'a str {
    teams
        .get(tid)
        .filter(|v| v.len() == 1)
        .and_then(BTreeSet::first)
        .map_or("", String::as_str)
}

fn observe(idx: &mut Index, name: &str, state: &str, hit: Hit, class: i32, year: i32) {
    if class == year {
        idx.add(name, state, hit);
    } else {
        idx.inventory.other_grade(&hit.athlete, class);
        idx.inventory.record(name, state, &hit, false);
    }
}
fn rank_mark<'a>(
    p: &'a Value,
    aid: &str,
    name: &str,
    school: &str,
    grade: &str,
) -> (&'a str, String) {
    if let Some(r) = list(p, "marks")
        .find(|r| r.get(0).map(text) == Some(aid) && r.get(3).map(text) == Some(grade))
    {
        let result = r.get(2).map_or("", text);
        if result.starts_with("/result/") {
            return (
                r.get(1).map_or("", text),
                format!("https://www.athletic.net{result}"),
            );
        }
    }
    let mut matches = list(p, "full_table").filter(|r| {
        r.get(4).map(text) == Some(name)
            && r.get(12).map(text) == Some(school)
            && r.get(9).map(text) == Some(grade)
    });
    let mark = matches.next().and_then(|r| r.get(6)).map_or("", text);
    (
        if matches.next().is_none() { mark } else { "" },
        String::new(),
    )
}
fn division(label: &str) -> &'static str {
    let s = label.to_ascii_lowercase();
    if s.starts_with("girls") || s.starts_with("women") {
        "Girls"
    } else if s.starts_with("boys") || s.starts_with("men") {
        "Boys"
    } else {
        "Unknown"
    }
}
fn ranking(p: &Value, idx: &mut Index, teams: &Teams, year: i32) -> Result<()> {
    let (link, season, grade, class, discipline) = ranking_info(p, idx)?;
    let url = field(p, "url");
    let xc = discipline == "XC";
    let browser = p.get("sport").is_some();
    list(p, "rows").try_for_each(|r| -> Result<()> {
        let Ok([name, aid, tid, four, five]) = fields(r) else {
            idx.evidence.issues = idx.evidence.issues.saturating_add(1);
            return Ok(());
        };
        let known = team_state(teams, tid);
        if !xc && !browser && !teams.contains_key(tid) {
            idx.inventory.missing.insert(aid.into());
        }
        let (school, state) = if browser {
            (
                four,
                if !known.is_empty() && known != five {
                    ""
                } else {
                    five
                },
            )
        } else {
            if r.get(3).and_then(Value::as_i64) != Some(i64::from(grade)) {
                idx.evidence.issues = idx.evidence.issues.saturating_add(1);
                return Ok(());
            }
            (five, known)
        };
        let sex = if link.path().contains("/f/") {
            "Girls"
        } else {
            "Boys"
        };
        let event = field(p, "heading").split_once('|').map_or_else(
            || link.path().rsplit('/').next().map_or("", str::trim),
            |(_, v)| v.trim(),
        );
        let (mark, result) = rank_mark(p, aid, name, school, &grade.to_string());
        idx.evidence.add(Entry {
            id: aid,
            name,
            state,
            sport: discipline,
            season,
            sex,
            event,
            mark,
            result: &result,
            url,
        });
        let h = Hit {
            athlete: aid.into(),
            team: tid.into(),
            school: school.into(),
            xc,
            url: url.into(),
            detail: format!("{discipline} · {}, grade {grade}", field(p, "heading")),
        };
        observe(idx, name, state, h, class, year);
        Ok(())
    })
}

fn bio(p: &Value, idx: &mut Index, teams: &Teams, year: i32, url: &str) -> Result<()> {
    let aid = url.split('/').nth(4).context("Invalid profile URL")?;
    let name = field(p, "name");
    list(p, "seasons").for_each(|s| {
        let Some((season, class)) = heading_class(field(s, "heading")) else {
            return;
        };
        if let Some(tid) = field(s, "team").split('/').nth(2) {
            let hit = Hit {
                athlete: aid.into(),
                team: tid.into(),
                school: field(s, "school").into(),
                xc: false,
                url: url.into(),
                detail: super::joined(field(s, "heading"), field(s, "example")),
            };
            let sport = if field(s, "heading").split_whitespace().nth(1) == Some("Indoor") {
                "Indoor"
            } else {
                "Outdoor"
            };
            idx.inventory.page(url, sport, season, "Bio");
            idx.evidence.add(Entry {
                id: aid,
                name,
                state: team_state(teams, tid),
                sport,
                season,
                sex: "Unknown",
                event: "Bio",
                mark: "",
                result: "",
                url,
            });
            if class != year {
                idx.inventory.other_grade(aid, class);
                idx.inventory
                    .record(name, team_state(teams, tid), &hit, false);
                return;
            }
            idx.inventory
                .record(name, team_state(teams, tid), &hit, true);
            idx.observations
                .insert((url.into(), aid.into(), tid.into(), athlete_key(name)));
        }
    });
    Ok(())
}
fn batch(p: &Value, idx: &mut Index, teams: &Teams, year: i32) -> Result<()> {
    let url = field(p, "url");
    let kind = field(p, "kind");
    if kind == "ranking" || p.get("sport").is_some() && url.contains("/rankings/list/") {
        return ranking(p, idx, teams, year);
    }
    if let Some(first) = p.get("firstRoster") {
        return roster(first, idx, teams);
    }
    if !athletic(url) {
        return Ok(());
    }
    match kind {
        "profile" => {
            bio(p, idx, teams, year, url)?;
        }
        "roster" => roster(p, idx, teams)?,
        "team-records" => {
            let tid = url.split('/').nth(4).context("Missing record team")?;
            let season = url
                .split('/')
                .nth(6)
                .context("Missing season")?
                .parse::<i32>()?;
            let state = team_state(teams, tid);
            let state = if state_code(field(p, "state")) == Some(state) {
                state
            } else {
                ""
            };
            let sport = match url.split('/').nth(5) {
                Some("track-and-field-outdoor") => "Outdoor",
                Some("track-and-field-indoor") => "Indoor",
                Some("cross-country") => "XC",
                _ => anyhow::bail!("Unexpected record discipline"),
            };
            ensure!(
                field(p, "heading").starts_with(&format!("{season} ")),
                "Record season mismatch"
            );
            idx.inventory.page(url, sport, season, "School records");
            list(p, "rows").try_for_each(|r| -> Result<()> {
                let [name, aid] = fields(r)?;
                idx.evidence.add(Entry {
                    id: aid,
                    name,
                    state,
                    sport,
                    season,
                    sex: "Unknown",
                    event: "School records",
                    mark: "",
                    result: "",
                    url,
                });
                let grade = r
                    .get(2)
                    .and_then(Value::as_i64)
                    .filter(|g| (9..=12).contains(g));
                let xc = sport == "XC";
                let active = r.get(3).and_then(Value::as_u64).is_some_and(|v| v > 0);
                let dated = season == 2026 && !xc || field(p, "grade_basis") == "season";
                let class = grade.and_then(|g| {
                    i64::from(season)
                        .checked_add(if xc { 13 } else { 12 })?
                        .checked_sub(g)
                });
                let eligible = active && dated && class == Some(i64::from(year));
                let detail = if active && dated && grade.is_some() {
                    format!(
                        "{season} {sport}, grade {}",
                        grade.context("Grade required")?
                    )
                } else {
                    format!("{season} {sport} school list, target class unconfirmed")
                };
                let hit = Hit {
                    athlete: aid.into(),
                    team: tid.into(),
                    school: field(p, "school").into(),
                    xc,
                    url: url.into(),
                    detail,
                };
                if eligible && !state.is_empty() {
                    idx.add(name, state, hit);
                } else {
                    if dated && active && class.is_some_and(|c| c != i64::from(year)) {
                        idx.inventory
                            .other_grade(aid, i32::try_from(class.context("Class")?)?);
                    }
                    idx.inventory.record(name, state, &hit, eligible);
                }
                Ok(())
            })?;
        }
        _ => {}
    }
    Ok(())
}

fn heading_class(title: &str) -> Option<(i32, i32)> {
    let season = title.split_whitespace().next()?.parse::<i32>().ok()?;
    let grade = (9..=12).find(|g| title.ends_with(&format!(" {g}th Grade")))?;
    Some((season, season.checked_add(12)?.checked_sub(grade)?))
}
fn roster(p: &Value, idx: &mut Index, teams: &Teams) -> Result<()> {
    let url = field(p, "url");
    ensure!(athletic(url), "Invalid roster source");
    let team = url.split('/').nth(4).context("Missing roster team")?;
    let season = url
        .split('/')
        .nth(6)
        .context("Roster year")?
        .parse::<i32>()?;
    let sport = match url.split('/').nth(5) {
        Some("track-and-field-outdoor") => "Outdoor",
        Some("track-and-field-indoor") => "Indoor",
        Some("cross-country") => "XC",
        _ => anyhow::bail!("Unexpected roster discipline"),
    };
    idx.inventory.page(url, sport, season, "Roster");
    list(p, "rows").try_for_each(|r| -> Result<()> {
        let [name, aid] = fields(r)?;
        idx.evidence.add(Entry {
            id: aid,
            name,
            state: team_state(teams, team),
            sport,
            season,
            sex: "Unknown",
            event: "Roster",
            mark: "",
            result: "",
            url,
        });
        idx.inventory.record(
            name,
            team_state(teams, team),
            &Hit {
                athlete: aid.into(),
                team: team.into(),
                school: field(p, "school").into(),
                xc: sport == "XC",
                url: url.into(),
                detail: format!("{season} {sport} roster, grade unconfirmed"),
            },
            false,
        );
        idx.observations
            .insert((url.into(), aid.into(), team.into(), athlete_key(name)));
        Ok(())
    })
}

fn tsv_race(path: &Path, item: &Value, idx: &mut Index, teams: &Teams, year: i32) -> Result<()> {
    let mut tsv = csv::ReaderBuilder::new().delimiter(b'\t').from_path(path)?;

    let season = field(item, "date")
        .get(..4)
        .context("XC year")?
        .parse::<i32>()?;
    let g = number(item, "grade").context("XC grade")?;
    if (9..=12).contains(&g) {
        let class = season
            .checked_add(13)
            .and_then(|s| s.checked_sub(g))
            .context("XC year")?;
        ensure!(
            athletic(field(item, "url")) && field(item, "url").contains("/CrossCountry/meet/"),
            "Invalid XC source"
        );
        idx.inventory.page(field(item, "url"), "XC", season, "Race");
        tsv.records().try_for_each(|rec| -> Result<()> {
            let r = rec?;
            let tid = r.get(4).context("team")?;
            if r.get(2).is_some_and(|mark| !mark.is_empty()) {
                idx.evidence.add(Entry {
                    id: r.get(3).context("athlete")?,
                    name: r.get(0).context("name")?,
                    state: team_state(teams, tid),
                    sport: "XC",
                    season,
                    sex: division(field(item, "event")),
                    event: field(item, "event"),
                    mark: r.get(2).context("mark")?,
                    result: "",
                    url: field(item, "url"),
                });
                observe(
                    idx,
                    r.get(0).context("name")?,
                    team_state(teams, tid),
                    Hit {
                        athlete: r.get(3).context("athlete")?.into(),
                        team: tid.into(),
                        school: r.get(1).context("school")?.into(),
                        xc: true,
                        url: field(item, "url").into(),
                        detail: format!("{season} XC race, grade {g}"),
                    },
                    class,
                    year,
                );
            }
            Ok(())
        })?;
    }

    Ok(())
}
fn races(dir: &Path, idx: &mut Index, teams: &Teams, year: i32) -> Result<()> {
    let manifest: Value =
        serde_json::from_reader(fs::File::open(dir.join("five-state-results.json"))?)?;
    list(&manifest, "browser_captures")
        .chain(list(&manifest, "results"))
        .try_for_each(|item| -> Result<()> {
            let name = field(item, "file");
            ensure!(
                Path::new(name).file_name().and_then(|f| f.to_str()) == Some(name),
                "Unexpected filename"
            );
            let path = dir.join(name);

            ensure!(
                format!("{:x}", Sha256::digest(fs::read(&path)?)) == field(item, "sha256"),
                "XC checksum mismatch"
            );
            if std::path::Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("tsv"))
            {
                return tsv_race(&path, item, idx, teams, year);
            }
            let mut grade = None;
            lines(&path, |p| {
                if p.get("format").is_some() {
                    grade = number(p, "grade")
                        .filter(|g| (9..=12).contains(g))
                        .zip(number(p, "season"));
                    return Ok(());
                }
                let Some((g, season)) = grade else {
                    return Ok(());
                };
                let url = field(p, "url");
                ensure!(
                    athletic(url) && url.contains("/CrossCountry/meet/"),
                    "Unexpected XC race URL"
                );
                let class = season
                    .checked_add(13)
                    .and_then(|s| s.checked_sub(g))
                    .context("XC year")?;
                idx.inventory.page(url, "XC", season, "Race");
                list(p, "rows").try_for_each(|r| -> Result<()> {
                    let [name, school, mark, aid, tid] = fields(r)?;
                    if !mark.is_empty() {
                        idx.evidence.add(Entry {
                            id: aid,
                            name,
                            state: team_state(teams, tid),
                            sport: "XC",
                            season,
                            sex: division(field(p, "eventHeading")),
                            event: field(p, "event"),
                            mark,
                            result: r.get(5).map_or("", text),
                            url,
                        });
                        observe(
                            idx,
                            name,
                            team_state(teams, tid),
                            Hit {
                                athlete: aid.into(),
                                team: tid.into(),
                                school: school.into(),
                                xc: true,
                                url: url.into(),
                                detail: format!("{season} XC · {}, grade {g}", field(p, "meet")),
                            },
                            class,
                            year,
                        );
                    }
                    Ok(())
                })
            })
        })
}

pub(super) fn load(args: &Args) -> Result<Index> {
    let mut idx = Index::default();
    let mut teams = Teams::new();
    let paths = fs::read_dir(&args.captures)?
        .map(|p| p.map(|e| e.path()))
        .collect::<std::io::Result<BTreeSet<_>>>()?;
    paths
        .iter()
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|s| {
                s.ends_with(".ndjson")
                    && (s.ends_with("-directory.ndjson")
                        || s.starts_with("track-directory-bridge-"))
            })
        })
        .try_for_each(|path| lines(path, |p| directory(&mut teams, p)))?;
    paths
        .iter()
        .filter(|p| {
            p.file_name().and_then(|n| n.to_str()).is_some_and(|s| {
                s.ends_with(".ndjson")
                    && (s.ends_with("-directory.ndjson")
                        || s.starts_with("track-batch-")
                        || s.starts_with("xc-batch-")
                        || s.starts_with("indoor-batch-")
                        || s == "slate-browser-rankings.ndjson")
            })
        })
        .try_for_each(|path| lines(path, |p| batch(p, &mut idx, &teams, args.graduation_year)))?;
    if let Some(dir) = &args.xc_races {
        races(dir, &mut idx, &teams, args.graduation_year)?;
    }
    Ok(idx)
}

#[derive(Deserialize)]
struct Review {
    sha256: String,
    rows: Vec<Vec<Value>>,
    summary: Value,
}
#[derive(Deserialize)]
struct Proof {
    row: usize,
    athlete: String,
    state: String,
    school: String,
    #[serde(rename = "proof")]
    citations: Vec<(String, String, String)>,
}

fn confirm(row: &Row, m: &Member, proof: &Proof, index: &Index) -> Result<()> {
    let [
        _,
        _,
        _,
        state,
        _,
        tf,
        xc,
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
        _,
        te,
        tu,
        ce,
        cu,
        ..,
    ] = row;
    ensure!(
        proof.state == *state
            && !proof.school.is_empty()
            && !school.is_empty()
            && authority.starts_with("https://")
            && !proof.citations.is_empty(),
        "Incomplete school evidence on row {}",
        m.id
    );
    ensure!(
        proof.citations.len()
            == usize::from(!tf.is_empty()).saturating_add(usize::from(!xc.is_empty())),
        "Sport count mismatch"
    );
    proof.citations.iter().try_for_each(|(kind, team, url)| {
        let (profile, details, source) = if kind.starts_with("XC") {
            (xc, ce, cu)
        } else {
            (tf, te, tu)
        };
        ensure!(
            profile.split('/').nth(4) == Some(proof.athlete.as_str())
                && url == source
                && !details.is_empty(),
            "Incorrect citation on row {}",
            m.id
        );
        ensure!(
            index.observations.contains(&(
                url.clone(),
                proof.athlete.clone(),
                team.clone(),
                m.key.clone()
            )),
            "No supporting {kind} observation for row {}",
            m.id
        );
        Ok(())
    })
}

pub(super) fn reviewed(
    dir: &Path,
    digest: &str,
    members: &[Member],
    idx: &Index,
    year: i32,
) -> Result<(Vec<Row>, Value)> {
    let review: Review = serde_json::from_slice(&fs::read(dir.join("after.json"))?)?;
    ensure!(
        year == 2028 && digest == review.sha256 && members.len() == review.rows.len(),
        "Reviewed checkpoint belongs to another Slate"
    );
    let proofs: Vec<Proof> = serde_json::from_slice(&fs::read(dir.join("proof.json"))?)?;
    let mut lookup = BTreeMap::new();
    let mut ids = BTreeSet::new();
    proofs.into_iter().try_for_each(|p| -> Result<()> {
        ensure!(
            ids.insert(p.athlete.clone()) && lookup.insert(p.row, p).is_none(),
            "Duplicate reviewed identity"
        );
        Ok(())
    })?;
    let rows = review
        .rows
        .into_iter()
        .zip(members)
        .map(|(cells, m)| -> Result<Row> {
            ensure!(
                cells.len() == 24
                    && cells.first().and_then(Value::as_u64) == Some(u64::try_from(m.id)?),
                "Invalid source row"
            );
            let row: Row = std::array::from_fn(|i| {
                if i == 0 {
                    m.id.to_string()
                } else {
                    cells.get(i).map_or("", text).to_owned()
                }
            });
            let [
                _,
                name,
                school,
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
                _,
                _,
                track,
                _,
                xc,
                _,
                previous,
                ..,
            ] = &row;
            ensure!(
                name == &m.name
                    && school == &m.school
                    && STATUSES.contains(&status.as_str())
                    && STATUSES.contains(&previous.as_str()),
                "Slate mismatch at row {}",
                m.id
            );
            if status == "matched" {
                confirm(
                    &row,
                    m,
                    &lookup.remove(&m.id).context("No identity receipt")?,
                    idx,
                )?;
            } else {
                ensure!(
                    confidence.is_empty(),
                    "Unconfirmed identity marked high confidence"
                );
            }
            if status != "ambiguous" {
                ensure!(
                    (status == "not searched") == (track.is_empty() && xc.is_empty()),
                    "Missing or contradictory search coverage"
                );
            }
            Ok(row)
        })
        .collect::<Result<Vec<_>>>()?;
    ensure!(lookup.is_empty(), "Unused identity receipts");
    Ok((rows, review.summary))
}

fn ranking_info(p: &Value, idx: &mut Index) -> Result<(Url, i32, i32, i32, &'static str)> {
    let url = field(p, "url");
    let link = Url::parse(url)?;
    let xc = link.path().starts_with("/CrossCountry/rankings/list/");
    ensure!(
        athletic(url) && (xc || link.path().starts_with("/TrackAndField/rankings/list/")),
        "Invalid ranking URL"
    );
    let indoor = field(p, "heading").to_ascii_lowercase().contains("indoor");
    ensure!(
        matches!(
            (field(p, "competition"), indoor),
            ("", _) | ("outdoor" | "xc", false) | ("indoor", true)
        ),
        "Conflicting competition"
    );
    let browser = p.get("sport").is_some();
    let season =
        number(p, if browser { "year" } else { "season" }).context("Missing ranking year")?;
    let grade = link
        .query_pairs()
        .find(|(k, _)| k == "grades")
        .context("Missing grade")?
        .1
        .parse::<i32>()?;
    ensure!(
        (9..=12).contains(&grade) && field(p, "heading").starts_with(&format!("{season} ")),
        "Conflicting ranking year or grade"
    );
    let class = season
        .checked_add(if xc { 13 } else { 12 })
        .and_then(|s| s.checked_sub(grade))
        .context("Invalid year")?;
    let page = link
        .query_pairs()
        .find(|(k, _)| k == "page")
        .map(|(_, v)| v.parse::<u64>())
        .transpose()?
        .map_or(1, |v| v);
    if browser {
        ensure!(
            number(p, "grade") == Some(grade)
                && p.get("page").and_then(Value::as_u64) == Some(page)
                && field(p, "sport") == if xc { "XC" } else { "Track & field" },
            "Wrong page or sport"
        );
    }
    let event = link
        .query_pairs()
        .find(|(k, _)| k == "eventType")
        .map_or_else(String::new, |(_, v)| format!("&eventType={v}"));
    idx.pages
        .entry(format!(
            "https://www.athletic.net{}?grades={grade}{event}",
            link.path()
        ))
        .or_default()
        .insert(page);
    let discipline = if xc {
        "XC"
    } else if indoor {
        "Indoor"
    } else {
        "Outdoor"
    };
    idx.inventory.page(url, discipline, season, "Ranking");

    Ok((link, season, grade, class, discipline))
}
