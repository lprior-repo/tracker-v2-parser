use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::time::Duration;
const TRIAL: &str =
    "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=79";
async fn dispatch(
    client: &reqwest::Client,
    method: &str,
    body: &Value,
    key: &str,
) -> Result<Value> {
    let response = client
        .post(format!(
            "http://127.0.0.1:28097/AthleticSignedBrowser/{method}"
        ))
        .header("idempotency-key", key)
        .json(body)
        .send()
        .await?
        .error_for_status()?;
    let receipt: Value = response.json().await?;
    println!("{} | {key} | {receipt}", chrono::Utc::now());
    Ok(receipt)
}
fn qualified(value: &Value) -> bool {
    value.get("phase") == Some(&json!("saved"))
        && value.get("verified_trial") == Some(&json!(true))
        && value.get("url") == Some(&json!(TRIAL))
        && value.get("capture_source") == Some(&json!("open_signed_tab"))
        && value.get("requests") == Some(&json!(0))
        && value
            .get("rows")
            .and_then(Value::as_u64)
            .is_some_and(|n| (99..=100).contains(&n))
        && value.get("marks") == value.get("rows")
}
async fn review_history(client: &reqwest::Client, mode: &str) -> Result<()> {
    let boys = "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=26";
    let reviewed = dispatch(client, "diagnose_xc", &json!(boys), "lp11-xc26-grades-v1").await?;
    ensure!(
        reviewed.get("phase") == Some(&json!("saved"))
            && reviewed.get("url") == Some(&json!(boys))
            && reviewed
                .get("marks")
                .and_then(Value::as_u64)
                .is_some_and(|m| m > 0),
        "Reviewed grade page was not saved"
    );
    let warm = matches!(mode, "warm-trial" | "warm" | "national" | "classes");
    if warm {
        let reviewed_url =
            "https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=185";
        let saved = dispatch(
            client,
            "diagnose_xc",
            &json!(reviewed_url),
            "lp11-xc185-publisher-v2",
        )
        .await?;
        ensure!(
            saved.get("url") == Some(&json!(reviewed_url))
                && saved.get("phase") == Some(&json!("saved"))
                && saved
                    .get("marks")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0),
            "Reviewed socket incident not saved"
        );
        if mode == "warm-trial" {
            return Ok(());
        }
    }
    if mode == "national" {
        let page =
            "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=91";
        let review = dispatch(
            client,
            "diagnose_xc",
            &json!(page),
            "lp11-xc91-transport-v1",
        )
        .await?;
        ensure!(
            review.get("phase") == Some(&json!("saved"))
                && review.get("url") == Some(&json!(page))
                && review
                    .get("marks")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0),
            "XC 91 not verified"
        );
    }

    Ok(())
}
const BATCH: usize = 20;

fn more(batch: &Value, requested: usize) -> Result<bool> {
    let rows = batch.as_array().context("Invalid local batch receipt")?;
    ensure!(
        (1..=requested).contains(&rows.len()),
        "Invalid batch length"
    );
    for (i, receipt) in rows.iter().enumerate() {
        match receipt.get("phase").and_then(Value::as_str) {
            Some("saved") => {}
            Some("empty") if i.checked_add(1) == Some(rows.len()) => return Ok(false),
            _ => bail!("Acquisition stopped. Review local receipts"),
        }
    }
    ensure!(rows.len() == requested, "Incomplete local batch");
    Ok(true)
}

fn handoff(bridge: u32, previous: Option<u32>) -> Result<(String, usize, u32, usize)> {
    let base = format!("lp11-national-classes-{bridge}");
    let remaining = 1_000_000_u32.saturating_sub(bridge);
    if let Some(n) = previous {
        ensure!((1..=remaining / 8).contains(&n), "Invalid previous batch");
        Ok((
            format!("{base}-batch8-{n}"),
            8,
            remaining.saturating_sub(n.saturating_mul(8)),
            BATCH,
        ))
    } else {
        Ok((base, 1, remaining, 8))
    }
}

async fn batched(client: &reqwest::Client, large: bool) -> Result<()> {
    let bridge = std::env::args()
        .nth(2)
        .context("Specify the next class invocation at handoff")?
        .parse::<u32>()?;
    ensure!(
        (533..=1_000_000).contains(&bridge),
        "Invalid class invocation"
    );
    let previous = if large {
        Some(
            std::env::args()
                .nth(3)
                .context("Specify the pending batch of eight")?
                .parse::<u32>()?,
        )
    } else {
        None
    };
    let (key, outstanding, remaining, size) = handoff(bridge, previous)?;
    let prior = dispatch(client, "collect", &json!(outstanding), &key).await?;
    if !more(&prior, outstanding)? {
        return Ok(());
    }
    groups(client, &key, size, remaining).await
}
async fn recover_group(client: &reqwest::Client, track: bool) -> Result<()> {
    let (page, key, remaining) = if track {
        (
            "https://www.athletic.net/TrackAndField/rankings/list/168416/f/100m?grades=10&page=80",
            "lp11-classes-track80-abort-v2",
            999_223,
        )
    } else {
        (
            "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=445",
            "lp11-classes-xc445-v1",
            999_282,
        )
    };
    let receipt = dispatch(client, "diagnose_xc", &json!(page), key).await?;
    ensure!(
        receipt.get("url") == Some(&json!(page))
            && receipt.get("phase") == Some(&json!("saved"))
            && receipt
                .get("marks")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0),
        "Reviewed ranking not verified"
    );
    groups(client, key, BATCH, remaining).await
}
async fn groups(client: &reqwest::Client, key: &str, size: usize, remaining: u32) -> Result<()> {
    let limit = remaining
        .checked_div(u32::try_from(size)?)
        .context("Invalid batch size")?;
    for i in 1..=limit {
        let next = format!("{key}-batch{size}-{i}");
        let value = dispatch(client, "collect", &json!(size), &next).await?;
        if !more(&value, size)? {
            return Ok(());
        }
    }
    bail!("Page budget reached")
}
fn selected_mode() -> Result<String> {
    let mode = std::env::args().nth(1).context(
        "Specify trial, fresh, resume, warm-trial, warm, national, classes, batch, batch20, xc445, track80, concurrent, pipeline, steady, settled, ramp, twenty, xc252, shared, xc247, xc191, xc212, xc249, track344, dbresume, track356, xc449, track21, headless or compact",
    )?;
    ensure!(
        matches!(
            mode.as_str(),
            "trial"
                | "fresh"
                | "resume"
                | "warm-trial"
                | "warm"
                | "national"
                | "classes"
                | "batch"
                | "batch20"
                | "xc445"
                | "track80"
                | "concurrent"
                | "pipeline"
                | "steady"
                | "settled"
                | "ramp"
                | "twenty"
                | "xc252"
                | "shared"
                | "xc247"
                | "xc191"
                | "xc212"
                | "xc249"
                | "track344"
                | "dbresume"
                | "track356"
                | "xc449"
                | "track21"
                | "headless"
                | "compact"
        ),
        "Specify trial, fresh, resume, warm-trial, warm, national, classes, batch, batch20, xc445, track80, concurrent, pipeline, steady, settled, ramp, twenty, xc252, shared, xc247, xc191, xc212, xc249, track344, dbresume, track356, xc449, track21, headless or compact"
    );
    Ok(mode)
}
fn loopback_client(mode: &str) -> Result<reqwest::Client> {
    Ok(reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_mins(match mode {
            "batch20" | "xc445" | "track80" | "concurrent" | "pipeline" | "steady" | "settled"
            | "ramp" | "twenty" | "xc252" | "shared" | "xc247" | "xc191" | "xc212" | "xc249"
            | "track344" | "dbresume" | "track356" | "xc449" | "track21" | "headless"
            | "compact" => 205,
            "batch" => 85,
            _ => 13,
        }))
        .build()?)
}
fn stream(mode: &str) -> Option<(&'static str, usize, u32)> {
    match mode {
        "compact" => Some(("lp11-classes-compact-v1", 50, 996_000)),
        "shared" => Some(("lp11-classes-shared-v1", BATCH.saturating_mul(10), 991_000)),
        "headless" => Some((
            "athletic-classes-headless-v1",
            BATCH.saturating_mul(5),
            981_000,
        )),
        "track21" => Some(("lp11-classes-track21-v1", BATCH.saturating_mul(5), 982_000)),
        "xc449" => Some(("lp11-classes-xc449-v1", BATCH.saturating_mul(5), 983_000)),
        "track356" => Some((
            "lp11-classes-track356-v1",
            BATCH.saturating_mul(10),
            984_000,
        )),
        "dbresume" => Some((
            "lp11-classes-dbresume-v1",
            BATCH.saturating_mul(10),
            985_000,
        )),
        "track344" => Some((
            "lp11-classes-track344-v1",
            BATCH.saturating_mul(10),
            986_000,
        )),
        "xc249" => Some(("lp11-classes-xc249-v1", BATCH.saturating_mul(10), 987_000)),
        "xc212" => Some(("lp11-classes-xc212-v1", BATCH.saturating_mul(10), 988_000)),
        "xc191" => Some(("lp11-classes-xc191-v1", BATCH.saturating_mul(10), 989_000)),
        "xc247" => Some(("lp11-classes-xc247-v1", BATCH.saturating_mul(5), 990_000)),
        "xc252" => Some(("lp11-classes-xc252-v1", BATCH.saturating_mul(5), 992_000)),
        "twenty" => Some(("lp11-classes-twenty-v1", BATCH.saturating_mul(10), 993_000)),
        "ramp" => Some(("lp11-classes-ramp-v1", BATCH.saturating_mul(5), 994_000)),
        "settled" => Some(("lp11-classes-settled-v1", BATCH.saturating_mul(5), 995_000)),
        "steady" => Some(("lp11-classes-steady-v1", BATCH.saturating_mul(5), 997_000)),
        "pipeline" => Some(("lp11-classes-stream-v1", BATCH.saturating_mul(5), 998_000)),
        "concurrent" => Some(("lp11-classes-parallel-v1", BATCH, 999_123)),
        _ => None,
    }
}
async fn reconcile_saved(client: &reqwest::Client) -> Result<()> {
    let reply = dispatch(
        client,
        "reconcile_saved",
        &json!("track344-batch-2-postgres-lock"),
        "track344-batch-2-reconcile-v1",
    )
    .await?;
    ensure!(
        reply.get("applied").and_then(Value::as_bool) == Some(true)
            && reply
                .get("pages")
                .and_then(Value::as_array)
                .is_some_and(|rows| {
                    rows.len() == 49
                        && rows
                            .iter()
                            .all(|item| item.get("phase").and_then(Value::as_str) == Some("saved"))
                }),
        "Pending database recovery"
    );
    Ok(())
}
#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<()> {
    let mode = selected_mode()?;
    let client = loopback_client(&mode)?;
    if mode == "dbresume" {
        reconcile_saved(&client).await?;
    }
    if let Some((key, size, limit)) = stream(&mode) {
        return groups(&client, key, size, limit).await;
    }
    if matches!(mode.as_str(), "xc445" | "track80") {
        return recover_group(&client, mode == "track80").await;
    }
    if matches!(mode.as_str(), "batch" | "batch20") {
        return batched(&client, mode == "batch20").await;
    }
    let receipt = dispatch(
        &client,
        "rendered_trial",
        &json!(TRIAL),
        "lp11-page79-rendered-v1",
    )
    .await?;
    ensure!(qualified(&receipt), "No verified page 79 receipt. Stopped");
    if mode == "trial" {
        return Ok(());
    }
    let xc = "https://www.athletic.net/CrossCountry/rankings/list/85948/f/5000?grades=11&page=40";
    let fresh = dispatch(&client, "diagnose_xc", &json!(xc), "lp11-xc40-heading-v10").await?;
    ensure!(
        fresh.get("url") == Some(&json!(xc))
            && fresh.get("phase") == Some(&json!("saved"))
            && fresh
                .get("requests")
                .and_then(Value::as_u64)
                .is_some_and(|n| (1..=350).contains(&n))
            && fresh
                .get("marks")
                .and_then(Value::as_u64)
                .is_some_and(|n| n > 0),
        "No fresh saved ranking. Stopped"
    );
    if mode == "fresh" {
        return Ok(());
    }
    review_history(&client, &mode).await?;
    if mode == "warm-trial" {
        return Ok(());
    }
    let warm = mode == "warm";
    let (first, version) = if mode == "classes" {
        let page =
            "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=260";
        let saved = dispatch(
            &client,
            "diagnose_xc",
            &json!(page),
            "lp11-classes-xc260-v1",
        )
        .await?;
        ensure!(
            saved.get("phase") == Some(&json!("saved"))
                && saved.get("url") == Some(&json!(page))
                && saved
                    .get("marks")
                    .and_then(Value::as_u64)
                    .is_some_and(|n| n > 0),
            "XC 260 not verified"
        );
        (533, "classes")
    } else if mode == "national" {
        (364, "v3")
    } else if warm {
        (149, "v2")
    } else {
        (3, "v1")
    };
    for i in first..=1_000_000_u32 {
        let value = dispatch(
            &client,
            "collect",
            &json!(1),
            &format!("lp11-national-{version}-{i}"),
        )
        .await?;
        if !more(&value, 1)? {
            return Ok(());
        }
    }
    bail!("Page budget reached")
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_a_smaller_worker_when_switching_then_use_a_separate_bounded_stream() {
        assert_eq!(
            stream("compact"),
            Some(("lp11-classes-compact-v1", 50, 996_000))
        );
        assert_eq!(
            stream("twenty"),
            Some(("lp11-classes-twenty-v1", 200, 993_000))
        );
        assert_eq!(
            stream("xc252"),
            Some(("lp11-classes-xc252-v1", 100, 992_000))
        );
        assert_eq!(
            stream("shared"),
            Some(("lp11-classes-shared-v1", 200, 991_000))
        );
        assert_eq!(
            stream("xc247"),
            Some(("lp11-classes-xc247-v1", 100, 990_000))
        );
        assert_eq!(
            stream("xc191"),
            Some(("lp11-classes-xc191-v1", 200, 989_000))
        );
        assert_eq!(
            stream("xc212"),
            Some(("lp11-classes-xc212-v1", 200, 988_000))
        );
        assert_eq!(
            stream("xc249"),
            Some(("lp11-classes-xc249-v1", 200, 987_000))
        );
        assert_eq!(
            stream("track344"),
            Some(("lp11-classes-track344-v1", 200, 986_000))
        );
        assert_eq!(
            stream("dbresume"),
            Some(("lp11-classes-dbresume-v1", 200, 985_000))
        );
        assert_eq!(
            stream("track356"),
            Some(("lp11-classes-track356-v1", 200, 984_000))
        );
        assert_eq!(
            stream("headless"),
            Some(("athletic-classes-headless-v1", 100, 981_000))
        );
        assert_eq!(
            stream("track21"),
            Some(("lp11-classes-track21-v1", 100, 982_000))
        );
        assert_eq!(
            stream("xc449"),
            Some(("lp11-classes-xc449-v1", 100, 983_000))
        );
        assert_eq!(stream("ramp"), Some(("lp11-classes-ramp-v1", 100, 994_000)));
        assert_eq!(
            stream("settled"),
            Some(("lp11-classes-settled-v1", 100, 995_000))
        );
        assert_eq!(
            stream("steady"),
            Some(("lp11-classes-steady-v1", 100, 997_000))
        );
        assert_eq!(
            stream("pipeline"),
            Some(("lp11-classes-stream-v1", 100, 998_000))
        );
        assert_eq!(
            stream("concurrent"),
            Some(("lp11-classes-parallel-v1", 20, 999_123))
        );
        assert_eq!(stream("trial"), None);
    }
    #[test]
    fn given_an_active_batch_when_switching_then_join_the_same_invocation_first() -> Result<()> {
        let (base, first, _, size) = handoff(647, None)?;
        let (key, pending, remaining, next) = handoff(647, Some(3))?;
        assert_eq!(key, format!("{base}-batch{size}-3"));
        assert_eq!((first, pending, remaining, next), (1, 8, 999329, 20));
        assert!(handoff(647, Some(0)).is_err());
        assert!(handoff(647, Some(u32::MAX)).is_err());
        Ok(())
    }
    #[test]
    fn given_a_batch_when_resuming_then_stop_at_first_failure_or_incomplete_reply() -> Result<()> {
        assert!(more(&json!(vec![json!({"phase":"saved"}); BATCH]), BATCH)?);
        assert!(!more(&json!([{"phase":"saved"},{"phase":"empty"}]), BATCH)?);
        for reply in [
            json!([]),
            json!([{"phase":"saved"}]),
            json!([{"phase":"saved"},{"phase":"stopped"}]),
            json!([{"phase":"empty"},{"phase":"saved"}]),
            json!(vec![json!({"phase":"saved"}); 19]),
            json!(vec![json!({"phase":"saved"}); 21]),
        ] {
            assert!(more(&reply, BATCH).is_err());
        }
        Ok(())
    }
    #[test]
    fn given_trial_receipt_when_deciding_to_resume_then_require_saved_marks_and_open_tab_provenance()
     {
        let receipt = json!({"phase":"saved","verified_trial":true,"url":TRIAL,"rows":99,"marks":99,"requests":0,"capture_source":"open_signed_tab"});
        assert!(qualified(&receipt));
        for key in [
            "capture_source",
            "phase",
            "verified_trial",
            "url",
            "rows",
            "marks",
            "requests",
        ] {
            let mut altered = receipt.clone();
            altered[key] = Value::Null;
            assert!(!qualified(&altered));
        }
    }
}
