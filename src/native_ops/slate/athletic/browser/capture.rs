use super::queue::route;
use anyhow::{Context, Result, bail, ensure};
use chromiumoxide::{
    Page,
    cdp::browser_protocol::{
        fetch::{self, ContinueRequestParams, EventRequestPaused},
        network::{self, EventLoadingFailed, EventLoadingFinished, EventResponseReceived},
    },
};
use futures::StreamExt;
use serde_json::{Value, json};
use std::{collections::BTreeSet, time::Duration};
use tokio::time::{Instant, sleep, sleep_until, timeout};
use url::Url;

pub(super) const WIRE: Duration = Duration::from_millis(1500);
pub(super) const PAGE: Duration = Duration::from_millis(12500);
pub(super) const SIGNAL: &str = r"(()=>{
if(location.origin!=='https://www.athletic.net')return 'outside';
const text=document.body?.innerText??'';
const refusal=text.match(/please wait and try again|too many requests|rate limit|forbidden|access denied|verify you are human|captcha challenge|blocked by a CF challenge|security system needs to double-check|just a moment|sign in to continue|log in to continue|subscribe to view|sign in required|login required|please sign in|sign in to view/i);
if(refusal)return 'notice:'+refusal[0].toLowerCase();
if([...document.querySelectorAll('iframe')].some(f=>/captcha|turnstile|challenges\.cloudflare\.com|challenge-platform/i.test(f.src+' '+f.title)))return 'captcha-frame';
if(document.querySelector('input[type=password]'))return 'password-form';
if(document.querySelector('tr.blurred-row'))return 'restricted-rows';
const link=text.slice(0,350).match(/\b(sign in|log in)\b/i);
if(link)return 'header:'+link[0].toLowerCase();
const account=[...document.querySelectorAll('button.athletic-header--btn')].some(b=>b.getClientRects().length&&b.innerText.trim()==='LP');
const log=[...document.querySelectorAll('a[href]')].some(a=>a.getClientRects().length&&a.origin===location.origin&&a.pathname==='/profile/LewisPrior1/log/');
if(account&&log)return 'signed';
return /(^|\n)\s*(\+\s*Post|Sign Out|Log Out)\s*($|\n)/i.test(text) ? 'signed' : 'unknown'
})()";

pub(super) const ACCESS: &str = SIGNAL;

pub(super) async fn access(page: &Page) -> Result<String> {
    page.evaluate_expression(ACCESS)
        .await
        .map_err(|_| anyhow::anyhow!("Unable to establish sign-in status"))?
        .into_value()
        .context("Missing visible account signal")
}

pub(super) const VISIBLE: &str = r#"(()=>{
const visible=n=>n?.getClientRects().length>0;
const text=n=>visible(n)?n.innerText.trim().replace(/\s+/g,' '):'';
const headings=[...document.querySelectorAll('h1,h2,h3')].map(text).filter(Boolean);
const table=[...document.querySelectorAll('table')].find(t=>t.querySelector('a[href*="/athlete/"]'));
const current=[...document.querySelectorAll('[aria-current=page],.pagination .active')].find(n=>visible(n)&&/^\d+$/.test(text(n)));
const pager=current?.closest('ul,nav,.pagination')??table?.parentElement?.nextElementSibling;
const page=Number(current?text(current):1);
const ranking=location.pathname.includes('/rankings/list/');
const records=location.pathname.endsWith('/athlete-records');
const links=[...document.querySelectorAll('a[href]')].filter(visible);
const rows=[];
if(ranking){
 for(const tr of table?.querySelectorAll('tr')??[]){
 const a=tr.querySelector('a[href*="/athlete/"]') ;
 if(!visible(a)||a.origin!==location.origin)continue;
 const team=[...tr.querySelectorAll('a[href*="/team/"]')].find(n=>text(n)&&n.origin===location.origin);
 const mark=[...tr.querySelectorAll('a[href*="/result/"]')].find(n=>text(n)&&!n.username&&!n.password&&n.pathname.startsWith('/result/')&&(n.origin===location.origin||n.origin==='http://www.athletic.net'));
 const grade=[...tr.querySelectorAll('td.grade')].find(visible)??[...tr.cells].find(n=>/^(9|10|11|12)$/.test(text(n))&&n.cellIndex>=8);
 rows.push([text(a),a.pathname,text(team),team?.pathname??'',text(grade),text(mark),mark?mark.origin+mark.pathname:'']);
 }
}else if(records){
 for(const tr of document.querySelectorAll('table tr.athlete')){
 const a=tr.querySelector('a[href*="/athlete/"]');
 if(!visible(a))continue;
 const grade=tr.innerText.match(/- (9|10|11|12)(?:th|st|nd|rd) Grade\s*$/)?.[1];
 let marks=0;
 for(let row=tr.nextElementSibling;row&&!row.classList.contains('athlete');row=row.nextElementSibling){
 if(visible(row)&&row.querySelector('a[href*="athletic.net/result/"]'))marks++;
 }
 rows.push([text(a),a.pathname,Number(grade)||null,marks]);
 }
}else{
 for(const a of links.filter(a=>a.pathname.startsWith('/athlete/'))){
 const n=text(a.querySelector('span'))||text(a);
 if(n)rows.push([n,a.pathname]);
 }
}
const next=[...pager?.querySelectorAll('a,button,.page-link')??[]].some(a=>visible(a)&&Number(text(a))===page+1);
const unavailable=ranking&&!rows.length&&!next&&headings.some(h=>/Performance List/.test(h))&&(/\b(no (results|performances|records|data|athletes|rankings|marks|entries)( were)?( found| available| match| to display)?|no matching results)\b/i.test(document.body.innerText)||(links.some(a=>a.closest('table')&&a.pathname.startsWith('/team/'))&&headings.some(h=>/relay|shuttle/i.test(h))));
return {page,headings,rows,next,unavailable,labels:links.filter(a=>a.pathname.includes('/rankings/list/')).map(text),links:links.filter(a=>a.origin===location.origin&&(a.pathname.startsWith('/team/')||a.pathname.includes('/rankings/list/'))).map(a=>a.href).slice(0,500)};
})()"#;

fn numeric(path: &str, kind: &str) -> Option<String> {
    let mut parts = path.trim_matches('/').split('/');
    if parts.next() != Some(kind) {
        return None;
    }
    let id = parts.next()?;
    id.parse::<u64>()
        .ok()
        .filter(|n| *n > 0)
        .map(|_| id.to_owned())
}
fn field(v: &Value, i: usize) -> &str {
    v.get(i).and_then(Value::as_str).unwrap_or_default().trim()
}

fn ranking(
    raw: &str,
    view: &Value,
    headings: &[Value],
    rows: &[Value],
    links: &mut BTreeSet<String>,
    records: &mut Vec<Value>,
) -> Result<Value> {
    let url = Url::parse(raw)?;
    let xc = url.path().starts_with("/CrossCountry/");
    let expected = if xc {
        "Cross Country Performance List"
    } else {
        "Track & Field Performance List"
    };
    let heading = headings
        .iter()
        .filter_map(Value::as_str)
        .find(|h| h.contains(expected))
        .context("Missing ranking heading")?;
    let season = heading
        .split_whitespace()
        .next()
        .context("Season")?
        .parse::<i32>()?;
    let grade = url
        .query_pairs()
        .find(|(k, _)| k == "grades")
        .context("Missing class filter")?
        .1
        .parse::<i32>()?;
    let page = url
        .query_pairs()
        .find(|(k, _)| k == "page")
        .map(|(_, v)| v.parse::<u64>())
        .transpose()?
        .unwrap_or(1);
    ensure!(
        view.get("page").and_then(Value::as_u64) == Some(page),
        "Wrong ranking page"
    );
    let mut marks = Vec::new();
    let mut grade_reviews = Vec::new();
    let mut seen = BTreeSet::new();
    for (index, row) in rows.iter().enumerate() {
        let name = field(row, 0);
        let school = field(row, 2);
        if !super::super::public_name(name) || school.is_empty() {
            continue;
        }
        let (Some(id), Some(tid)) = (
            numeric(field(row, 1), "athlete"),
            numeric(field(row, 3), "team"),
        ) else {
            continue;
        };
        let actual = field(row, 4).parse::<i32>().ok();
        if actual != Some(grade) {
            grade_reviews.push(json!({"source_row":index.saturating_add(1),"athlete_id":id,"expected":grade,"observed":actual,"reason":if actual.is_none(){"grade_missing_or_invalid"}else{"grade_mismatch"}}));
            continue;
        }
        if !seen.insert(id.clone()) {
            continue;
        }
        let link = field(row, 6);
        let result = link
            .strip_prefix("https://www.athletic.net")
            .or_else(|| link.strip_prefix("http://www.athletic.net"))
            .unwrap_or(link);
        if !field(row, 5).is_empty()
            && result.strip_prefix("/result/").is_some_and(|p| {
                !p.is_empty()
                    && p.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '/'))
            })
        {
            marks.push(json!([id, field(row, 5), result, field(row, 4)]));
        }
        records.push(json!([name, id, tid, grade, school]));
    }
    let next = if view.get("next").and_then(Value::as_bool) == Some(true) {
        let number = page.checked_add(1).context("Page overflow")?;
        let mut dest = url.clone();
        dest.query_pairs_mut()
            .clear()
            .extend_pairs(url.query_pairs().filter(|(k, _)| k != "page"))
            .append_pair("page", &number.to_string());
        links.insert(dest.to_string());
        Some(number)
    } else {
        None
    };
    Ok(
        json!({"kind":"ranking","url":raw,"competition":if xc{"xc"}else if heading.contains("Indoor"){"indoor"}else{"outdoor"},"heading":heading,"season":season,"next_page":next,"rows":records,"marks":marks,"grade_reviews":grade_reviews,"rows_skipped":rows.len().saturating_sub(records.len())}),
    )
}
pub(super) fn parse(raw: &str, state: &str, view: &Value) -> Result<(Value, Vec<String>)> {
    ensure!(route(raw), "Unexpected page");
    let url = Url::parse(raw)?;
    let headings = view
        .get("headings")
        .and_then(Value::as_array)
        .context("No headings")?;
    let rows = view
        .get("rows")
        .and_then(Value::as_array)
        .context("No result table")?;
    ensure!(
        !rows.is_empty() && rows.len() <= 10000,
        "No visible athlete rows or too many rows"
    );
    let mut links = BTreeSet::new();
    let mut records = Vec::new();
    let parts = url.path().trim_matches('/').split('/').collect::<Vec<_>>();
    let value = if let ["team", tid, discipline, y, tail @ ..] = parts.as_slice() {
        let year = y.parse::<i32>()?;
        let school = headings
            .first()
            .and_then(Value::as_str)
            .context("Missing team label")?;
        ensure!(
            !school.is_empty()
                && !state.is_empty()
                && view
                    .get("labels")
                    .and_then(Value::as_array)
                    .is_some_and(|a| a
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|s| super::super::state_code(s) == Some(state))),
            "Unverified team state"
        );
        let mut seen = BTreeSet::new();
        for row in rows {
            let name = field(row, 0);
            let path = field(row, 1);
            let Some(id) = numeric(path, "athlete") else {
                continue;
            };
            if !super::super::public_name(name) || !seen.insert(id.clone()) {
                continue;
            }
            let suffix = if *discipline == "cross-country" {
                "cross-country"
            } else {
                "track-and-field"
            };
            if path.split('/').nth(3) != Some(suffix) {
                continue;
            }
            if tail.is_empty() {
                records.push(json!([name, id]));
            } else {
                records.push(json!([name, id, row.get(2), row.get(3)]));
            }
        }
        let heading = if tail.is_empty() {
            String::new()
        } else {
            headings
                .iter()
                .filter_map(Value::as_str)
                .find(|h| h.starts_with(&format!("{year} ")) && h.ends_with("Athlete Records"))
                .context("Unexpected season heading")?
                .to_owned()
        };
        for address in view
            .get("links")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if address.starts_with(&format!("https://www.athletic.net/team/{tid}/"))
                && route(address)
            {
                links.insert(address.to_owned());
            }
        }
        json!({"kind":if tail.is_empty(){"roster"}else{"team-records"},"url":raw,"state":state,"season":year,"school":school,"heading":heading,"rows":records})
    } else {
        ranking(raw, view, headings, rows, &mut links, &mut records)?
    };
    ensure!(!records.is_empty(), "No qualified public rows");
    links.remove(raw);
    Ok((value, links.into_iter().collect()))
}

async fn render(page: &Page, url: &str, state: &str) -> Result<(Value, Vec<String>)> {
    page.goto(url)
        .await
        .map_err(|_| anyhow::anyhow!("Navigation interrupted"))?;
    for _ in 0..240 {
        match access(page).await?.as_str() {
            signal if !matches!(signal, "signed" | "unknown") => bail!("Access stopped: {signal}"),
            "signed" => {
                let current_url = page
                    .url()
                    .await
                    .context("No page URL")?
                    .context("Missing page URL")?;
                let current = Url::parse(&current_url).ok();
                let expected = Url::parse(url).ok();
                let key = |u: &Url| (u.origin().ascii_serialization(), u.path().to_owned());
                ensure!(
                    current.as_ref().map(&key) == expected.as_ref().map(&key),
                    "Unexpected redirect"
                );
                let view: Value = page
                    .evaluate_expression(VISIBLE)
                    .await
                    .map_err(|_| anyhow::anyhow!("Page unavailable"))?
                    .into_value()?;
                if view
                    .get("rows")
                    .and_then(Value::as_array)
                    .is_some_and(|r| !r.is_empty())
                {
                    return parse(url, state, &view);
                }
            }
            _ => {}
        }
        sleep(Duration::from_millis(750)).await;
    }
    bail!("Visible results or sign-in confirmation unavailable")
}

async fn gate(
    page: &Page,
    url: &str,
    state: &str,
    count: &mut i32,
) -> Result<(Value, Vec<String>)> {
    let mut requests = page.event_listener::<EventRequestPaused>().await?;
    let mut done = page.event_listener::<EventLoadingFinished>().await?;
    let mut errors = page.event_listener::<EventLoadingFailed>().await?;
    let mut responses = page.event_listener::<EventResponseReceived>().await?;
    page.execute(network::EnableParams::default()).await?;
    page.execute(fetch::EnableParams::default()).await?;
    let render = render(page, url, state);
    tokio::pin!(render);
    let mut next = Instant::now();
    let mut active = None;
    loop {
        tokio::select! {
            biased;
            Some(response)=responses.next()=>{
                let code=response.response.status;
                #[cfg(test)] eprintln!("status {code}");
                ensure!(!matches!(code,401|403|407|429|503),"Access stopped by HTTP {code}");
            }
            Some(failed)=errors.next()=>{
                if active.as_ref()==Some(&failed.request_id){bail!("Browser resource unavailable")}
            }
            Some(event)=done.next()=>{
                #[cfg(test)] eprintln!("finished active {}",active.as_ref()==Some(&event.request_id));
                if active.as_ref()==Some(&event.request_id){active=None;}
            }
            result=&mut render=>return result,
            Some(request)=requests.next(),if active.is_none()=>{
                #[cfg(test)] eprintln!("request {:?}",request.resource_type);
                ensure!(*count<350,"Page budget exhausted");
                let id=request.network_id.clone().context("Untracked browser resource")?;
                sleep_until(next).await;
                page.execute(ContinueRequestParams::new(request.request_id.clone())).await?;
                next=Instant::now().checked_add(WIRE).context("Clock overflow")?;
                *count=count.saturating_add(1);
                if *count==1||*count%10==0{eprintln!("{} | page requests released {} | in flight 1",chrono::Utc::now(),count);}
                active=Some(id);
            }
        }
    }
}
pub(super) async fn collect(
    browser: &chromiumoxide::Browser,
    url: &str,
    state: &str,
    count: &mut i32,
) -> Result<(Value, Vec<String>)> {
    ensure!(route(url), "Unexpected target");
    let page = browser.new_page("about:blank").await?;
    let outcome = timeout(Duration::from_mins(10), gate(&page, url, state, count)).await;
    page.close().await?;
    outcome.context("Page deadline")?
}

#[cfg(test)]
mod tests {
    use super::*;
    use chromiumoxide::{Browser, browser::BrowserConfig};
    use futures::TryStreamExt;
    use tokio::{
        io::{AsyncReadExt, AsyncWriteExt},
        net::TcpListener,
    };
    #[test]
    fn given_published_results_when_parsed_then_only_supported_sport_and_grade_are_used()
    -> Result<()> {
        let mut view = json!({"page":26,"headings":["2026 High School Cross Country Performance List"],"rows":[["Alex Example","/athlete/12/cross-country","North","/team/75/cross-country","11"]],"next":true});
        let raw =
            "https://www.athletic.net/CrossCountry/rankings/list/85948/m/5000?grades=11&page=26";
        let (value, links) = parse(raw, "", &view)?;
        assert_eq!(links, [raw.replace("page=26", "page=27")]);
        assert_eq!(
            value["rows"][0],
            json!(["Alex Example", "12", "75", 11, "North"])
        );
        view["rows"][0][4] = json!("12");
        assert!(parse(raw, "", &view).is_err());
        assert!(parse("https://www.athletic.net/login", "", &view).is_err());
        Ok(())
    }
    #[test]
    fn given_mixed_grade_evidence_then_quarantine_bad_rows_and_keep_correct_results() -> Result<()>
    {
        let rows: Vec<_> = ["11", "", "12", "11"]
            .into_iter()
            .enumerate()
            .map(|(i, gr)| {
                json!([
                    "Runner Example",
                    format!("/athlete/{}/cross-country", i + 1),
                    "North",
                    "/team/75/cross-country",
                    gr,
                    "20:22.1",
                    format!("/result/test{i}")
                ])
            })
            .collect();
        let view = json!({"page":26,"headings":["2026 High School Cross Country Performance List | 5,000 Meters"],"rows":rows,"next":true});
        let (value, links) = parse(super::super::queue::GRADE_REVIEW, "", &view)?;
        assert_eq!(value["rows_skipped"], 2);
        assert_eq!(
            value["marks"],
            json!([
                ["1", "20:22.1", "/result/test0", "11"],
                ["4", "20:22.1", "/result/test3", "11"]
            ])
        );
        assert_eq!(
            value["grade_reviews"][0]["reason"],
            "grade_missing_or_invalid"
        );
        assert_eq!(value["grade_reviews"][1]["observed"], 12);
        assert_eq!(value["grade_reviews"][1]["source_row"], 3);
        assert_eq!(
            links,
            [super::super::queue::GRADE_REVIEW.replace("page=26", "page=27")]
        );
        Ok(())
    }
    #[test]
    fn given_legacy_xc_links_when_reading_visible_marks_then_keep_only_provider_result_paths()
    -> Result<()> {
        let mut view = json!({"page":40,"headings":["2026 High School Cross Country Performance List | 5,000 Meters"],"rows":[["Runner Example","/athlete/12/cross-country","North","/team/75/cross-country","11","20:55.9",""]],"next":true});
        for (href, valid) in [
            ("http://www.athletic.net/result/abcDEF123XY", true),
            ("https://www.athletic.net/result/abcDEF123XY", true),
            ("/result/abcDEF123XY", true),
            ("http://www.athletic.net.invalid/result/abcDEF123XY", false),
            ("http://www.athletic.net@other.org/result/abc", false),
            ("https://example.org/result/abc", false),
        ] {
            view["rows"][0][6] = json!(href);
            let (value, links) = parse(super::super::queue::XC_REVIEW, "", &view)?;
            assert_eq!(
                links,
                [super::super::queue::XC_REVIEW.replace("page=40", "page=41")]
            );
            assert_eq!(
                value["marks"],
                if valid {
                    json!([["12", "20:55.9", "/result/abcDEF123XY", "11"]])
                } else {
                    json!([])
                }
            );
        }
        Ok(())
    }
    #[test]
    fn given_roster_links_when_discovering_then_reject_other_hosts_teams_and_credentials()
    -> Result<()> {
        let raw = "https://www.athletic.net/team/45/track-and-field-outdoor/2026";
        let valid = "https://www.athletic.net/team/45/track-and-field-indoor/2025";
        let view = json!({"labels":["Wisconsin"],"headings":["North"],"rows":[["Alex Example","/athlete/12/track-and-field"]],"links":[valid,"https://www.athletic.net/team/46/track-and-field-indoor/2025","https://other.invalid/team/45/cross-country/2026",format!("{valid}?key=invalid")]});
        let (value, links) = parse(raw, "WI", &view)?;
        assert_eq!(links, [valid]);
        assert_eq!(value["rows"][0], json!(["Alex Example", "12"]));
        assert!(parse(raw, "MN", &view).is_err());
        Ok(())
    }
    #[tokio::test]
    #[ignore = "launches a temporary Chrome profile against loopback"]
    async fn given_local_chrome_when_a_resource_returns_429_then_pace_and_stop() -> Result<()> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let url = format!("http://{}/", listener.local_addr()?);
        let profile = tempfile::tempdir()?;
        let config = BrowserConfig::builder()
            .disable_default_args()
            .arg("no-first-run")
            .respect_https_errors()
            .user_data_dir(profile.path())
            .build()
            .map_err(anyhow::Error::msg)?;
        let (mut browser, handler) = Browser::launch(config).await?;
        let pump = tokio::spawn(handler.try_for_each(|()| futures::future::ready(Ok(()))));
        let page = browser.new_page("about:blank").await?;
        let mut count = 0;
        let server = async {
            let mut times = vec![];
            let mut readers = futures::stream::FuturesUnordered::new();
            for (code, body) in [
                (
                    "200 OK",
                    "<html><img src='/resource'><img src='/after'></html>",
                ),
                ("429 Too Many Requests", "Please Wait And Try Again"),
            ] {
                let mut connection = loop {
                    tokio::select! {
                        accepted=listener.accept(),if readers.len()<8=>{
                            let (mut socket,_)=accepted?;
                            readers.push(async move{
                                let mut input=[0u8;4096];
                                let n=socket.read(&mut input).await?;
                                Ok::<_,anyhow::Error>((n,socket))
                            });
                        }
                        Some(read)=readers.next()=>{
                            let (n,socket)=read?;
                            if n>0{break socket;}
                        }
                    }
                };
                times.push(Instant::now());
                eprintln!("Local fixture sending {code}");
                let answer = format!(
                    "HTTP/1.1 {code}\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                connection.write_all(answer.as_bytes()).await?;
            }
            Ok::<_, anyhow::Error>(times)
        };
        let pair = timeout(Duration::from_secs(14), async {
            tokio::join!(server, async {
                let r = gate(&page, &url, "", &mut count).await;
                eprintln!("Gate ended {r:?}");
                r
            })
        })
        .await;
        eprintln!("released {count}");
        page.close().await?;
        browser.close().await?;
        browser.wait().await?;
        pump.await??;
        let (times, result) = pair?;
        let t = times?;
        assert_eq!(count, 2);
        assert!(t[1].duration_since(t[0]) > Duration::from_secs(1));
        eprintln!(
            "Two local Chrome requests separated by {:?}",
            t[1].duration_since(t[0])
        );
        assert!(
            result
                .expect_err("429 should stop")
                .to_string()
                .contains("429")
        );
        Ok(())
    }
}
