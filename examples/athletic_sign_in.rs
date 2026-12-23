use anyhow::{Context, Result, ensure};
use chromiumoxide::{Browser, BrowserConfig, Page};
use futures::TryStreamExt;
use std::{env, time::Duration};
use tokio::time::{sleep, timeout};

const HOME: &str = "https://www.athletic.net/account/login/?ReturnUrl=/";
const PROFILE: &str = "/home/lewis/.local/share/ScraperV2Native/AthleticRankings";
const UA: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/159.0.8154.58 Safari/537.36";

fn credential(key: &str) -> Result<String> {
    env::var(key).map_err(|_| anyhow::anyhow!("Missing {key} environment variable"))
}

async fn ready(page: &Page) -> Result<bool> {
    let state: String = page
        .evaluate_expression("document.readyState")
        .await
        .context("Evaluating document state")?
        .into_value()
        .context("Missing document state")?;
    Ok(state == "complete")
}

async fn has_password(page: &Page) -> Result<bool> {
    let found: bool = page
        .evaluate_expression("!!document.querySelector('input[type=password]')")
        .await
        .context("Checking sign-in form")?
        .into_value()
        .context("Missing form signal")?;
    Ok(found)
}

async fn click_sign_in(page: &Page) -> Result<()> {
    page.evaluate_expression(
        "(()=>{const el=[...document.querySelectorAll('a,button')].find(n=>/^\\s*(sign in|log in)\\s*$/i.test(n.innerText||''));if(el){el.click();return 'clicked'}return 'missing'})()",
    )
    .await
    .context("Clicking sign-in control")?;
    Ok(())
}

async fn fill(page: &Page, email: &str, password: &str) -> Result<()> {
    let script = format!(
        "(()=>{{\
const set=(sel,val)=>{{const el=document.querySelector(sel);if(!el)return false;el.value=val;el.dispatchEvent(new Event('input',{{bubbles:true}}));el.dispatchEvent(new Event('change',{{bubbles:true}}));return true}};\
const mail=set('input[type=email]',{email})||set('input[name*=mail i]',{email});\
const pass=set('input[type=password]',{password});\
if(!mail||!pass)return 'fields';\
const form=document.querySelector('form')||document.body;\
if(form.requestSubmit)form.requestSubmit();else form.submit();\
return 'submitted'}})()",
        email = serde_json::to_string(email).context("Encoding email")?,
        password = serde_json::to_string(password).context("Encoding password")?
    );
    let outcome: String = page
        .evaluate_expression(&script)
        .await
        .context("Filling sign-in form")?
        .into_value()
        .context("Missing fill outcome")?;
    ensure!(
        outcome == "submitted",
        "Sign-in form fill failed: {outcome}"
    );
    Ok(())
}

async fn signed(page: &Page) -> Result<bool> {
    let signal: String = page
        .evaluate_expression(
            "(()=>{const t=document.body?.innerText??'';return /Sign Out|Log Out/i.test(t)&&location.origin==='https://www.athletic.net'?'signed':'unknown'})()",
        )
        .await
        .context("Checking signed state")?
        .into_value()
        .context("Missing signed signal")?;
    Ok(signal == "signed")
}

#[tokio::main]
async fn main() -> Result<()> {
    let email = credential("ATHLETIC_SIGNIN_EMAIL")?;
    let password = credential("ATHLETIC_SIGNIN_PASSWORD")?;
    let config = BrowserConfig::builder()
        .disable_default_args()
        .arg("--no-first-run")
        .arg("--no-default-browser-check")
        .arg("--disable-blink-features=AutomationControlled")
        .arg("--window-size=1440,1000")
        .arg(format!("--user-agent={UA}"))
        .arg(format!("--user-data-dir={PROFILE}"))
        .request_timeout(Duration::from_mins(2))
        .build()
        .map_err(|_| anyhow::anyhow!("Chrome unavailable"))?;
    let (mut browser, handler) = Browser::launch(config).await?;
    let pump = tokio::spawn(handler.try_for_each(|()| futures::future::ready(Ok(()))));
    let result = async {
        let page = browser
            .new_page(HOME)
            .await
            .context("Opening athletic.net")?;
        for _ in 0..40 {
            if ready(&page).await? {
                break;
            }
            sleep(Duration::from_millis(750)).await;
        }
        if !has_password(&page).await? {
            click_sign_in(&page).await?;
            for _ in 0..40 {
                if has_password(&page).await? {
                    break;
                }
                sleep(Duration::from_millis(750)).await;
            }
        }
        if !has_password(&page).await? {
            let diag: String = page
                .evaluate_expression(
                    "JSON.stringify({url:location.href,title:document.title,body:(document.body?.innerText??'').slice(0,400),buttons:[...document.querySelectorAll('a,button')].filter(n=>/sign|log/i.test(n.innerText||'')).map(n=>(n.innerText||'').trim().slice(0,40)).slice(0,12)})",
                )
                .await
                .context("Collecting diagnostics")?
                .into_value()
                .context("Missing diagnostics")?;
            println!("diag {diag}");
        }
        ensure!(has_password(&page).await?, "Sign-in form unavailable");
        fill(&page, &email, &password).await?;
        let mut confirmed = false;
        for _ in 0..120 {
            if signed(&page).await? {
                confirmed = true;
                break;
            }
            sleep(Duration::from_secs(1)).await;
        }
        let url = page
            .url()
            .await
            .context("Missing final URL")?
            .context("Missing final URL value")?;
        ensure!(confirmed, "Sign-in not confirmed at {url}");
        println!("signed at {url}");
        Ok(())
    }
    .await;
    let closed = timeout(Duration::from_secs(20), browser.close()).await;
    let waited = timeout(Duration::from_secs(20), browser.wait()).await;
    let joined = pump.await;
    println!(
        "shutdown close={} wait={} pump={}",
        closed.is_ok(),
        waited.is_ok(),
        joined.is_ok()
    );
    result
}
