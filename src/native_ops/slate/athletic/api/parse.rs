use anyhow::{Context, Result, ensure};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::fmt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ApiScope {
    All,
    Rankings,
    Teams,
}

impl fmt::Display for ApiScope {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::All => f.write_str("all"),
            Self::Rankings => f.write_str("rankings"),
            Self::Teams => f.write_str("teams"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RankingsUrl {
    pub discipline: String,
    pub division: i64,
    pub gender: String,
    pub event: String,
    pub grades: i64,
    pub page: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamUrl {
    pub team_id: i64,
    pub sport_slug: String,
    pub sport_code: &'static str,
    pub year: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TargetUrl {
    Rankings(RankingsUrl),
    Team(TeamUrl),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HttpDisposition {
    Ok,
    NotFound,
    CircuitBreak(String),
    Failure(String),
}

#[must_use]
pub fn classify_http_status(status: u16) -> HttpDisposition {
    match status {
        200..=299 => HttpDisposition::Ok,
        404 => HttpDisposition::NotFound,
        401 => HttpDisposition::CircuitBreak("HTTP 401 unauthorized (cookie expired)".to_owned()),
        403 => HttpDisposition::CircuitBreak("HTTP 403 forbidden or access challenge".to_owned()),
        429 => HttpDisposition::CircuitBreak("HTTP 429 rate limited".to_owned()),
        other => HttpDisposition::Failure(format!("HTTP {other}")),
    }
}

#[must_use]
pub fn sport_code_for_slug(slug: &str) -> Option<&'static str> {
    match slug {
        "cross-country" => Some("xc"),
        "track-and-field-indoor" => Some("tfi"),
        "track-and-field-outdoor" => Some("tfo"),
        _ => None,
    }
}

pub fn parse_target_url(url: &str) -> Result<TargetUrl> {
    let trimmed = url.trim();
    ensure!(
        trimmed.starts_with("https://www.athletic.net/"),
        "Foreign host"
    );
    let (_, rest) = trimmed
        .split_once("//www.athletic.net/")
        .context("Missing host split")?;
    let (path_only, query) = rest.split_once('?').unwrap_or((rest, ""));
    let segments: Vec<&str> = path_only.split('/').collect();
    if segments.first() == Some(&"team") {
        let team_id: i64 = segments
            .get(1)
            .copied()
            .context("Missing team id")?
            .parse()
            .context("Team id not numeric")?;
        ensure!(team_id > 0, "Team id must be positive");
        let sport_slug = segments
            .get(2)
            .copied()
            .context("Missing team sport slug")?;
        let sport_code = sport_code_for_slug(sport_slug).context("Unknown team sport slug")?;
        let year: i64 = segments
            .get(3)
            .copied()
            .context("Missing team season year")?
            .parse()
            .context("Team season year not numeric")?;
        ensure!(
            (1900..=2100).contains(&year),
            "Team season year out of range"
        );
        return Ok(TargetUrl::Team(TeamUrl {
            team_id,
            sport_slug: sport_slug.to_owned(),
            sport_code,
            year,
        }));
    }
    let discipline = segments
        .first()
        .copied()
        .context("Missing discipline")?
        .to_owned();
    ensure!(
        discipline == "TrackAndField" || discipline == "CrossCountry",
        "Unknown discipline"
    );
    ensure!(
        segments.get(1) == Some(&"rankings") && segments.get(2) == Some(&"list"),
        "Not a rankings list"
    );
    let division: i64 = segments
        .get(3)
        .copied()
        .context("Missing division")?
        .parse()
        .context("Division not numeric")?;
    let gender = segments
        .get(4)
        .copied()
        .context("Missing gender")?
        .to_owned();
    ensure!(gender == "f" || gender == "m", "Unknown gender");
    let event = segments
        .get(5)
        .copied()
        .context("Missing event")?
        .to_owned();
    let grades = query
        .split_once("grades=")
        .context("Missing grades")?
        .1
        .split('&')
        .next()
        .context("Missing grades value")?
        .parse()
        .context("Grades not numeric")?;
    let page = match query.split_once("page=") {
        Some((_, rest)) => {
            let parsed: u32 = rest
                .split('&')
                .next()
                .context("Missing page value")?
                .parse()
                .context("Page not numeric")?;
            ensure!(parsed >= 1, "Page must be at least 1");
            parsed
        }
        None => 1,
    };
    Ok(TargetUrl::Rankings(RankingsUrl {
        discipline,
        division,
        gender,
        event,
        grades,
        page,
    }))
}

#[must_use]
pub fn next_rankings_page_url(url: &str, parts: &RankingsUrl, row_count: usize) -> Option<String> {
    if row_count < 100 || parts.page >= 1000 {
        return None;
    }
    let next_page = parts.page.checked_add(1)?;
    let (base, query) = url.split_once('?')?;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        if !pair.is_empty() && !pair.starts_with("page=") {
            kept.push(pair);
        }
    }
    let joined = kept.join("&");
    Some(format!("{base}?{joined}&page={next_page}"))
}

#[must_use]
pub fn build_rankings_request(parts: &RankingsUrl, short: Option<&str>) -> (String, Value) {
    let api_prefix = if parts.discipline == "TrackAndField" {
        "tfRankings"
    } else {
        "xcRankings"
    };
    let url = format!("https://www.athletic.net/api/v1/{api_prefix}/GetRankings");
    let q_params = if parts.page > 1 {
        json!({"depth": 100, "grades": [parts.grades], "page": parts.page})
    } else {
        json!({"depth": 100, "grades": [parts.grades]})
    };
    let body = if parts.discipline == "TrackAndField" {
        let event_short = short.map_or_else(|| parts.event.clone(), str::to_owned);
        json!({
            "reportType": "div",
            "mode": "list",
            "divListId": parts.division,
            "recordSetId": Value::Null,
            "locationId": Value::Null,
            "teamId": Value::Null,
            "listId": Value::Null,
            "meetId": Value::Null,
            "indoor": Value::Null,
            "eventShort": event_short,
            "gender": parts.gender,
            "qParams": q_params,
            "qualifyingListKey": "",
            "version": 2,
            "debug": "",
        })
    } else {
        let distance = parts.event.parse::<i64>().unwrap_or(0);
        json!({
            "reportType": "div",
            "mode": "list",
            "divListId": parts.division,
            "recordSetId": Value::Null,
            "locationId": Value::Null,
            "teamId": Value::Null,
            "listId": Value::Null,
            "meetId": Value::Null,
            "distance": distance,
            "gender": parts.gender,
            "qParams": q_params,
            "qualifyingListKey": "",
            "version": 2,
            "debug": "",
        })
    };
    (url, body)
}

#[must_use]
pub fn extract_rankings_rows(payload: &Value) -> Vec<Value> {
    payload
        .get("groupedRankings")
        .and_then(Value::as_array)
        .and_then(|groups| groups.first())
        .and_then(Value::as_array)
        .or_else(|| payload.get("rankings").and_then(Value::as_array))
        .or_else(|| payload.get("results").and_then(Value::as_array))
        .cloned()
        .unwrap_or_default()
}

#[must_use]
pub fn has_blurred_rows(payload: &Value) -> bool {
    extract_rankings_rows(payload)
        .iter()
        .any(|row| row.get("blurred").and_then(Value::as_bool) == Some(true))
}

#[must_use]
pub fn build_rankings_receipt(url: &str, payload: &Value) -> Value {
    let rows = extract_rankings_rows(payload);
    let count = rows.len();
    json!({
        "url": url,
        "source": "athletic_api",
        "rows": rows,
        "count": count,
        "hasMore": payload.get("hasMore").cloned().unwrap_or(Value::Null),
        "event": payload.get("event").cloned().unwrap_or(Value::Null),
    })
}

#[must_use]
pub fn extract_team_results(sport_code: &str, payload: &Value) -> (Value, Value, Value) {
    if sport_code == "xc" {
        let results = payload
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let meets = payload
            .get("meets")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        (
            Value::Array(results),
            Value::Array(Vec::new()),
            Value::Array(meets),
        )
    } else {
        let data = payload.get("data");
        let results = data
            .and_then(|obj| obj.get("athleteResults"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let relays = data
            .and_then(|obj| obj.get("relayResults"))
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        (
            Value::Array(results),
            Value::Array(relays),
            Value::Array(Vec::new()),
        )
    }
}

#[must_use]
pub fn build_team_receipt(
    url: &str,
    parts: &TeamUrl,
    core: &Value,
    athletes: &Value,
    calendar: &Value,
    season_results: &Value,
    relay_results: &Value,
) -> Value {
    let athlete_count = athletes.as_array().map_or(0, Vec::len);
    let calendar_count = calendar.as_array().map_or(0, Vec::len);
    let season_result_count = season_results.as_array().map_or(0, Vec::len);
    let relay_result_count = relay_results.as_array().map_or(0, Vec::len);
    json!({
        "url": url,
        "source": "athletic_api_team",
        "teamId": parts.team_id,
        "sport": parts.sport_code,
        "sportSlug": parts.sport_slug,
        "year": parts.year,
        "team": core.get("team").cloned().unwrap_or(Value::Null),
        "seasonInfo": core.get("seasonInfo").cloned().unwrap_or(Value::Null),
        "athletes": athletes,
        "athleteCount": athlete_count,
        "calendar": calendar,
        "calendarCount": calendar_count,
        "seasonResults": season_results,
        "seasonResultCount": season_result_count,
        "relayResults": relay_results,
        "relayResultCount": relay_result_count,
    })
}

#[must_use]
pub fn build_team_not_found_receipt(url: &str, parts: &TeamUrl) -> Value {
    json!({
        "url": url,
        "source": "athletic_api_team",
        "teamId": parts.team_id,
        "sport": parts.sport_code,
        "sportSlug": parts.sport_slug,
        "year": parts.year,
        "notFound": true,
        "athletes": [],
        "athleteCount": 0,
        "calendar": [],
        "calendarCount": 0,
        "seasonResults": [],
        "seasonResultCount": 0,
        "relayResults": [],
        "relayResultCount": 0,
    })
}

#[must_use]
pub const fn scope_select_sql(scope: ApiScope) -> &'static str {
    match scope {
        ApiScope::All => {
            "SELECT url FROM slate_athletic.browser_pages \
             WHERE status = 'pending' \
             AND (url LIKE '%/rankings/list/%' OR url LIKE '%/team/%') \
             ORDER BY priority, url LIMIT $1"
        }
        ApiScope::Rankings => {
            "SELECT url FROM slate_athletic.browser_pages \
             WHERE status = 'pending' \
             AND url LIKE '%/rankings/list/%' \
             ORDER BY priority, url LIMIT $1"
        }
        ApiScope::Teams => {
            "SELECT url FROM slate_athletic.browser_pages \
             WHERE status = 'pending' \
             AND url LIKE '%/team/%' \
             ORDER BY priority, url LIMIT $1"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_rankings_and_team_urls_when_parsing_then_extract_structured_targets() -> Result<()> {
        let tf = parse_target_url(
            "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10",
        )?;
        assert_eq!(
            tf,
            TargetUrl::Rankings(RankingsUrl {
                discipline: "TrackAndField".to_owned(),
                division: 168416,
                gender: "f".to_owned(),
                event: "100m".to_owned(),
                grades: 10,
                page: 1,
            })
        );

        let paged = parse_target_url(
            "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=3",
        )?;
        let TargetUrl::Rankings(paged_parts) = paged else {
            anyhow::bail!("Expected rankings target");
        };
        assert_eq!(paged_parts.page, 3);
        let (_, paged_body) = build_rankings_request(&paged_parts, None);
        assert_eq!(
            paged_body.get("qParams").and_then(|q| q.get("page")),
            Some(&json!(3))
        );
        assert_eq!(
            next_rankings_page_url(
                "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=3",
                &paged_parts,
                100
            ),
            Some(
                "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=4"
                    .to_owned()
            )
        );
        assert_eq!(
            next_rankings_page_url(
                "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=3",
                &paged_parts,
                42
            ),
            None
        );

        let xc = parse_target_url(
            "https://www.athletic.net/CrossCountry/rankings/list/68585/m/4828?grades=12",
        )?;
        let TargetUrl::Rankings(xc_parts) = xc else {
            anyhow::bail!("Expected rankings target");
        };
        let (endpoint, body) = build_rankings_request(&xc_parts, None);
        assert_eq!(
            endpoint,
            "https://www.athletic.net/api/v1/xcRankings/GetRankings"
        );
        assert_eq!(body.get("distance"), Some(&json!(4828)));

        let team_xc = parse_target_url("https://www.athletic.net/team/10276/cross-country/2026")?;
        assert_eq!(
            team_xc,
            TargetUrl::Team(TeamUrl {
                team_id: 10276,
                sport_slug: "cross-country".to_owned(),
                sport_code: "xc",
                year: 2026,
            })
        );

        let team_tfi =
            parse_target_url("https://www.athletic.net/team/10276/track-and-field-indoor/2026")?;
        assert_eq!(
            team_tfi,
            TargetUrl::Team(TeamUrl {
                team_id: 10276,
                sport_slug: "track-and-field-indoor".to_owned(),
                sport_code: "tfi",
                year: 2026,
            })
        );

        let team_tfo =
            parse_target_url("https://www.athletic.net/team/10276/track-and-field-outdoor/2026")?;
        assert_eq!(
            team_tfo,
            TargetUrl::Team(TeamUrl {
                team_id: 10276,
                sport_slug: "track-and-field-outdoor".to_owned(),
                sport_code: "tfo",
                year: 2026,
            })
        );

        assert!(parse_target_url("https://example.com/team/1/cross-country/2026").is_err());
        assert!(parse_target_url("https://www.athletic.net/team/0/cross-country/2026").is_err());
        assert!(parse_target_url("https://www.athletic.net/team/1/swimming/2026").is_err());
        Ok(())
    }

    #[test]
    fn given_http_status_codes_when_classifying_then_circuit_break_on_auth_or_rate_limit() {
        assert_eq!(classify_http_status(200), HttpDisposition::Ok);
        assert_eq!(classify_http_status(404), HttpDisposition::NotFound);
        assert!(matches!(
            classify_http_status(401),
            HttpDisposition::CircuitBreak(_)
        ));
        assert!(matches!(
            classify_http_status(403),
            HttpDisposition::CircuitBreak(_)
        ));
        assert!(matches!(
            classify_http_status(429),
            HttpDisposition::CircuitBreak(_)
        ));
        assert!(matches!(
            classify_http_status(502),
            HttpDisposition::Failure(_)
        ));
    }

    #[test]
    fn given_rankings_payload_when_checking_blur_then_detect_blurred_rows() {
        let blurred = json!({"groupedRankings": [[{"AthleteName": "A"}, {"blurred": true}]]});
        let clear = json!({"groupedRankings": [[{"AthleteName": "A", "blurred": false}]]});
        assert!(has_blurred_rows(&blurred));
        assert!(!has_blurred_rows(&clear));
    }

    #[test]
    fn given_team_result_payloads_when_extracting_then_preserve_tf_and_xc_rows() {
        let tf_payload = json!({
            "data": {
                "athleteResults": [{"IDResult": 1, "Event": "100 Meters"}],
                "relayResults": [{"IDResult": 2, "Event": "4x100 Relay"}]
            }
        });
        let (tf_rows, tf_relays, tf_meets) = extract_team_results("tfo", &tf_payload);
        assert_eq!(tf_rows.as_array().map(Vec::len), Some(1));
        assert_eq!(tf_relays.as_array().map(Vec::len), Some(1));
        assert_eq!(tf_meets.as_array().map(Vec::len), Some(0));

        let xc_payload = json!({
            "results": [{"IDResult": 3, "Distance": 5000.0}],
            "meets": [{"IDMeet": 10, "MeetName": "Invite"}]
        });
        let (xc_rows, xc_relays, xc_meets) = extract_team_results("xc", &xc_payload);
        assert_eq!(xc_rows.as_array().map(Vec::len), Some(1));
        assert_eq!(xc_relays.as_array().map(Vec::len), Some(0));
        assert_eq!(xc_meets.as_array().map(Vec::len), Some(1));
    }
}
