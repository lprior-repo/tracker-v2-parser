use super::{CHROME, directory};
use anyhow::{Context, Result, ensure};
use chromiumoxide::{
    Browser,
    browser::BrowserConfig,
    cdp::browser_protocol::browser::{
        Bounds, GetWindowBoundsParams, GetWindowForTargetParams, SetWindowBoundsParams, WindowState,
    },
};
use futures::TryStreamExt;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf, time::Duration};
use tokio::time::{sleep, timeout};

fn fixture() -> Result<Vec<String>> {
    let bytes =
        fs::read(env::var_os("ATHLETIC_LOCAL_FIXTURE").context("Local page 79 fixture required")?)?;
    ensure!(
        format!("{:x}", Sha256::digest(&bytes))
            == "4a352d1c7b7cba2c38db3e1b9f61ca615979e994495b3cb41b387b9ef0df9bf2",
        "Unexpected fixture"
    );
    let saved: Value = serde_json::from_slice(&bytes)?;
    ensure!(
        saved["verified_trial"] == true && saved["next_page"] == 80,
        "Expected reviewed page"
    );
    let rows = saved["rows"].as_array().context("No rows")?;
    let marks = saved["marks"].as_array().context("No marks")?;
    ensure!(
        rows.len() == 99 && marks.len() == rows.len(),
        "Incomplete fixture"
    );
    rows.iter()
        .zip(marks)
        .map(|(row, mark)| {
            ensure!(
                row[1] == mark[0] && row[3] == 10,
                "Mismatched grade or result"
            );
            Ok(format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&(row, mark))?)
            ))
        })
        .collect()
}

async fn replay(browser: &Browser, hashes: &[String]) -> Result<Value> {
    let page = browser.new_page("about:blank").await?;
    let window = browser
        .execute(GetWindowForTargetParams {
            target_id: Some(page.target_id().clone()),
        })
        .await?
        .result
        .window_id;
    browser
        .execute(SetWindowBoundsParams::new(
            window.clone(),
            Bounds {
                window_state: Some(WindowState::Minimized),
                ..Bounds::default()
            },
        ))
        .await?;
    for _ in 0..40 {
        let state = browser
            .execute(GetWindowBoundsParams::new(window.clone()))
            .await?
            .result
            .bounds
            .window_state;
        if state == Some(WindowState::Minimized) {
            break;
        }
        sleep(Duration::from_millis(100)).await;
    }
    ensure!(
        browser
            .execute(GetWindowBoundsParams::new(window.clone()))
            .await?
            .result
            .bounds
            .window_state
            == Some(WindowState::Minimized),
        "Window did not minimize"
    );
    let table = hashes
        .iter()
        .map(|s| format!("<tr><td>{s}</td></tr>"))
        .collect::<String>();
    page.set_content(format!(r#"<meta http-equiv="Content-Security-Policy" content="default-src 'none'"><title>Offline receipt check</title><table>{table}</table>"#)).await?;
    let rows:Vec<String>=page.evaluate_expression("Array.from(document.querySelectorAll('tr'), row=>row.getClientRects().length ? row.innerText : '')").await?.into_value()?;
    ensure!(rows == hashes, "Offline receipt mismatch");
    let resources: u32 = page
        .evaluate_expression("performance.getEntriesByType('resource').length")
        .await?
        .into_value()?;
    ensure!(
        resources == 0 && page.url().await?.as_deref() == Some("about:blank"),
        "Unexpected navigation"
    );
    ensure!(
        browser
            .execute(GetWindowBoundsParams::new(window))
            .await?
            .result
            .bounds
            .window_state
            == Some(WindowState::Minimized),
        "Window changed state"
    );
    Ok(
        json!({"fixture_page":79,"hashes_matched":rows.len(),"before":"minimized","after":"minimized","external_resources":resources,"mode":"local hashed rows only","live_requests":0}),
    )
}

#[tokio::test]
#[ignore = "requires local macOS Chrome and the reviewed page 79 capture"]
async fn given_local_chrome_when_minimized_then_read_only_the_saved_ranking() -> Result<()> {
    let hashes = fixture()?;
    let parent = PathBuf::from(env::var_os("HOME").context("Home unavailable")?)
        .join("Library/Application Support/ScraperV2Native");
    let config = BrowserConfig::builder()
        .chrome_executable(CHROME)
        .disable_default_args()
        .with_head()
        .incognito()
        .arg("no-first-run")
        .arg("no-default-browser-check")
        .arg("disable-background-networking")
        .respect_https_errors()
        .user_data_dir(directory(&parent)?)
        .build()
        .map_err(anyhow::Error::msg)?;
    let (mut browser, handler) = Browser::launch(config).await?;
    let pump = tokio::spawn(handler.try_for_each(|()| futures::future::ready(Ok(()))));
    let check = timeout(Duration::from_secs(20), replay(&browser, &hashes)).await;
    let closed = browser.close().await;
    let waited = browser.wait().await;
    let pumped = pump.await;
    let report = check??;
    closed?;
    waited?;
    pumped??;
    println!("OFFLINE_WINDOW {report}");
    Ok(())
}
