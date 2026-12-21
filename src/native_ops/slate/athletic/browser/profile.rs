mod catalog;
mod channel;
use super::{
    capture,
    pace::{CanceledPage, Event, Gate},
    parallel::Budget,
    queue,
};
use anyhow::{Context, Result, ensure};
use chromiumoxide::{
    Command, Connection,
    cdp::{
        browser_protocol::{
            browser::BrowserContextId,
            fetch, network, page,
            target::{self, SessionId, TargetId},
        },
        js_protocol::runtime::EvaluateParams,
    },
    types::{CallId, EventMessage, Message, Response},
};
use serde_json::{Value, json};
use std::{path::PathBuf, time::Duration};
use tokio::time::{Instant, timeout};

fn expired_handle(code: i64, message: &str) -> bool {
    code == -32602
        && matches!(
            message,
            "Invalid InterceptionId" | "Invalid InterceptionId."
        )
}
#[test]
fn expired_handle_only_accepts_chrome_cancellation() {
    assert!(expired_handle(-32602, "Invalid InterceptionId"));
    assert!(!expired_handle(-32602, "Forbidden"));
    assert!(!expired_handle(403, "Invalid InterceptionId"));
    assert!(!expired_handle(-32602, "Invalid parameters"));
}
fn paired_cancellation(pending: &mut Option<CallId>, id: CallId, expired: bool) -> bool {
    if *pending != Some(id) {
        return false;
    }
    *pending = None;
    expired
}
#[test]
fn given_interrupted_continue_when_chrome_replies_then_pair_only_one_matching_expiration() {
    let mut pending = Some(CallId::new(7));
    assert!(!paired_cancellation(&mut pending, CallId::new(6), true));
    assert!(paired_cancellation(&mut pending, CallId::new(7), true));
    assert!(!paired_cancellation(&mut pending, CallId::new(7), true));
    let mut denied = Some(CallId::new(8));
    assert!(!paired_cancellation(
        &mut denied,
        CallId::new(8),
        expired_handle(403, "Forbidden")
    ));
    assert!(denied.is_none());
}
pub(super) fn endpoint(meta: &str) -> Result<String> {
    let mut lines = meta.lines();
    let port = lines.next().context("Missing local port")?.parse::<u16>()?;
    let id = lines
        .next()
        .and_then(|s| s.strip_prefix("/devtools/browser/"))
        .context("Missing browser endpoint")?;
    ensure!(
        port >= 1024
            && lines.next().is_none()
            && (1..=80).contains(&id.len())
            && id.chars().all(|c| c.is_ascii_hexdigit() || c == '-'),
        "Invalid local Chrome endpoint"
    );
    Ok(format!("ws://127.0.0.1:{port}/devtools/browser/{id}"))
}

struct Ranking {
    id: TargetId,
    url: String,
    next: String,
    previous: Vec<String>,
}
fn identifiers(receipt: &Value) -> Vec<String> {
    receipt
        .get("rows")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| r.get(1).and_then(Value::as_str))
        .map(str::to_owned)
        .collect()
}
fn verify_reloaded(receipt: &Value, last: &Ranking) -> Result<()> {
    let ids = identifiers(receipt);
    ensure!(
        receipt.get("kind").and_then(Value::as_str) == Some("ranking")
            && receipt.get("url").and_then(Value::as_str) == Some(last.next.as_str())
            && !ids.is_empty()
            && ids != last.previous,
        "Missing or stale ranking after browser cancellation"
    );
    Ok(())
}
impl Ranking {
    fn advance(&self) -> Result<String> {
        let number = url::Url::parse(&self.next)?
            .query_pairs()
            .find(|(k, _)| k == "page")
            .context("No page number")?
            .1
            .parse::<u64>()?;
        Ok(format!(
            r"(()=>{{
            if(location.href!=={} || ({})!=='signed') return false;
            const visible=n=>n.getClientRects().length>0;
            const current=[...document.querySelectorAll('[aria-current=page],.pagination .active')].find(n=>visible(n)&&Number(n.innerText.trim())==={number}-1);
            const pager=current?.closest('ul,nav,.pagination');
            const el=[...(pager?.querySelectorAll('a,button,.page-link')??[])].find(n=>visible(n)&&Number(n.innerText.trim())==={number});
            if(!el||el.disabled||el.getAttribute('aria-disabled')==='true'||el.target==='_blank'||(el.href && el.origin!==location.origin))return false;
            el.click();return true;
        }})()",
            json!(self.url),
            capture::ACCESS
        ))
    }
}

pub(super) struct Profile {
    pub(super) budget: Option<std::sync::Arc<Budget>>,
    warm: Option<Ranking>,
    opened: Instant,
    menu: Option<(TargetId, String, String)>,
    client: channel::Channel,
    tab: Option<SessionId>,
    context: Option<BrowserContextId>,
    gate: Gate,
    navigation: Option<CallId>,
    interrupted_continue: Option<CallId>,
}
const DISABLE_REALTIME: &str = r"(() => {
    for (const name of ['WebSocket','WebTransport']) {
        Object.defineProperty(window, name, {value:undefined, configurable:false, writable:false});
    }
})()";
const REALTIME_OFF: &str = r"['WebSocket','WebTransport'].every(name=>{
    const p=Object.getOwnPropertyDescriptor(window,name);
    return p && p.configurable===false && p.writable===false && p.value===undefined;
})";
fn realtime_policy() -> page::AddScriptToEvaluateOnNewDocumentParams {
    let mut policy = page::AddScriptToEvaluateOnNewDocumentParams::new(DISABLE_REALTIME);
    policy.run_immediately = Some(true);
    policy
}
fn check_preflight(result: Option<&Value>) -> Result<()> {
    ensure!(
        result.and_then(Value::as_bool) == Some(true),
        "Real-time network controls unavailable on blank tab"
    );
    Ok(())
}
fn web_requests() -> fetch::EnableParams {
    fetch::EnableParams {
        patterns: Some(
            ["http://*", "https://*"]
                .into_iter()
                .map(|scheme| fetch::RequestPattern {
                    url_pattern: Some(scheme.to_owned()),
                    request_stage: Some(fetch::RequestStage::Request),
                    resource_type: None,
                })
                .collect(),
        ),
        handle_auth_requests: None,
    }
}
fn expression(script: String) -> EvaluateParams {
    let mut params = EvaluateParams::new(script);
    params.return_by_value = Some(true);
    params
}
#[derive(Default)]
struct RenderState {
    signal: String,
    idle_since: Option<Instant>,
    first_header: Option<Instant>,
}
fn mark_source(receipt: &mut Value, warm: bool) -> Result<()> {
    let obj = receipt.as_object_mut().context("Missing receipt")?;
    obj.insert(
        "capture_source".into(),
        json!(if warm {
            "signed_pagination"
        } else {
            "new_signed_tab"
        }),
    );
    obj.insert("observed_at".into(), json!(chrono::Utc::now()));
    Ok(())
}
fn ranking_gap(
    snapshot: &Value,
    url: &str,
    ready: bool,
    now: Instant,
    since: &mut Option<Instant>,
) -> Option<Value> {
    if !ready
        || snapshot.get(1) != Some(&json!("complete"))
        || snapshot.pointer("/2/unavailable") != Some(&json!(true))
        || url.contains("page=")
        || !url.contains("/rankings/list/")
    {
        *since = None;
        return None;
    }
    (now.duration_since(*since.get_or_insert(now))>=Duration::from_secs(5)).then(||json!({"kind":"ranking-gap","url":url,"reason":"No individual rows in published result view","headings":snapshot.pointer("/2/headings"),"observed_at":chrono::Utc::now(),"rows":[],"marks":[]}))
}
fn full_ranking(signed: bool, url: &str, snapshot: &Value) -> bool {
    let heading = if url.contains("/CrossCountry/") {
        "Cross Country Performance List"
    } else {
        "Track & Field Performance List"
    };
    signed
        && url.contains("/rankings/list/")
        && snapshot
            .pointer("/2/headings")
            .and_then(Value::as_array)
            .is_some_and(|h| {
                h.iter().filter_map(Value::as_str).any(|v| {
                    v.contains(heading)
                        && v.split_whitespace()
                            .next()
                            .is_some_and(|s| s.parse::<u16>().is_ok())
                })
            })
        && snapshot.pointer("/2/next").and_then(Value::as_bool) == Some(true)
        && snapshot
            .pointer("/2/rows")
            .and_then(Value::as_array)
            .is_some_and(|v| {
                (100..=10000).contains(&v.len())
                    && v.iter().any(|r| {
                        r.get(5)
                            .and_then(Value::as_str)
                            .is_some_and(|m| !m.is_empty())
                            && r.get(6)
                                .and_then(Value::as_str)
                                .is_some_and(|p| p.contains("/result/"))
                    })
            })
}
impl RenderState {
    fn inspect(&mut self, snapshot: &Value, gate: &Gate, now: Instant) -> Result<bool> {
        let signal = snapshot
            .get(0)
            .and_then(Value::as_str)
            .context("Unexpected document location")?;
        let ready = snapshot
            .get(1)
            .and_then(Value::as_str)
            .context("No document state")?;
        ensure!(
            signal != "realtime-enabled",
            "Real-time network controls lost after navigation"
        );
        if self.signal != signal {
            eprintln!(
                "{} | signal {signal} | ready {ready} | released {} | idle {}",
                chrono::Utc::now(),
                gate.count,
                gate.idle()
            );
            signal.clone_into(&mut self.signal);
        }
        if signal == "signed" {
            self.first_header = None;
            return Ok(true);
        }
        ensure!(
            matches!(signal, "unknown" | "header:sign in" | "header:log in"),
            "Access stopped: {signal}"
        );
        if signal.starts_with("header:") {
            let since = self.first_header.get_or_insert(now);
            ensure!(
                now.duration_since(*since) < Duration::from_mins(4),
                "Signed access not confirmed: {signal}"
            );
        }
        if gate.idle() && ready == "complete" {
            let since = self.idle_since.get_or_insert(now);
            ensure!(
                now.duration_since(*since) < Duration::from_secs(5),
                "Signed access not confirmed: {signal}"
            );
        } else {
            self.idle_since = None;
        }
        Ok(false)
    }
}
impl Profile {
    pub(super) async fn open() -> Result<Self> {
        let (profile, _) = Self::pool(1).await?;
        Ok(profile)
    }
    pub(super) async fn pool(slots: u8) -> Result<(Self, Vec<Self>)> {
        ensure!((1..=20).contains(&slots), "Invalid Chrome pool size");
        let file = PathBuf::from(std::env::var_os("HOME").context("No local home")?).join(
            if cfg!(target_os = "linux") {
                ".config/google-chrome/DevToolsActivePort"
            } else {
                "Library/Application Support/Google/Chrome/DevToolsActivePort"
            },
        );
        let info = tokio::fs::symlink_metadata(&file)
            .await
            .context("Chrome debugging is not enabled")?;
        ensure!(
            info.is_file() && info.len() <= 256,
            "Invalid Chrome connection metadata"
        );
        let local = endpoint(&tokio::fs::read_to_string(file).await?)?;
        eprintln!("Waiting for local Chrome approval");
        let client = timeout(Duration::from_hours(24), Connection::connect(local))
            .await
            .context("Chrome approval timed out. No browser requests sent")?
            .map_err(|_| anyhow::anyhow!("Chrome connection unavailable or declined"))?;
        Self::from_browser(client, slots, false).await
    }
    pub(super) async fn headless(slots: u8, local: String) -> Result<(Self, Vec<Self>)> {
        let client = timeout(Duration::from_secs(10), Connection::connect(local))
            .await?
            .map_err(|_| anyhow::anyhow!("Dedicated browser unavailable"))?;
        Self::from_browser(client, slots, true).await
    }
    async fn from_browser(
        client: Connection<Event>,
        slots: u8,
        managed: bool,
    ) -> Result<(Self, Vec<Self>)> {
        let mut profiles = channel::channels(client, slots)
            .into_iter()
            .map(|client| Self {
                client,
                budget: None,
                warm: None,
                opened: Instant::now(),
                menu: None,
                tab: None,
                context: None,
                gate: Gate::default(),
                navigation: None,
                interrupted_continue: None,
            });
        let mut profile = profiles.next().context("No Chrome channels")?;
        if managed {
            timeout(Duration::from_secs(15), profile.check_owned_browser()).await??;
        } else {
            timeout(Duration::from_mins(2), profile.check_tab()).await??;
        }
        let peers = profiles
            .map(|mut p| {
                p.context.clone_from(&profile.context);
                p
            })
            .collect();
        Ok((profile, peers))
    }
    fn send<C: Command>(&mut self, cmd: &C) -> Result<CallId> {
        self.client.submit_command(
            cmd.identifier(),
            self.tab.clone(),
            serde_json::to_value(cmd)?,
        )
    }
    async fn receive(&mut self) -> Result<Option<Response>> {
        match self.client.receive().await? {
            Message::Response(r) => {
                let expired = r
                    .error
                    .as_ref()
                    .is_some_and(|e| expired_handle(e.code, &e.message));
                if paired_cancellation(&mut self.interrupted_continue, r.id, expired) {
                    eprintln!("Matched Chrome expiry to the previously canceled request");
                    return Ok(None);
                }
                if let Some(error) = r.error {
                    if expired_handle(error.code, &error.message)
                        && self.budget.is_some()
                        && self.navigation.is_none()
                    {
                        eprintln!("Chrome canceled an interception before acknowledging it");
                        return Err(CanceledPage.into());
                    }
                    let category = match error.message.as_str() {
                        "Invalid InterceptionId" | "Invalid InterceptionId." => {
                            "expired interception"
                        }
                        "No resource with given identifier found" => "expired resource",
                        "Session with given id not found." => "tab disconnected",
                        _ => "unclassified",
                    };
                    anyhow::bail!(
                        "Chrome declined a command ({category}, code {})",
                        error.code
                    );
                }
                if self.navigation == Some(r.id) {
                    ensure!(
                        r.result.is_some_and(
                            |v| v.get("errorText").is_none() && v.get("loaderId").is_some()
                        ),
                        "Navigation failed"
                    );
                    self.navigation = None;
                    return Ok(None);
                }
                Ok(Some(r))
            }
            Message::Event(e) => {
                if self
                    .tab
                    .as_ref()
                    .is_some_and(|t| Some(t.as_ref()) == e.session_id())
                {
                    self.gate.observe(e).inspect_err(|error| {
                        if !error.is::<CanceledPage>()
                            && let Some(b) = &self.budget
                        {
                            b.stop();
                        }
                    })?;
                }
                Ok(None)
            }
        }
    }
    async fn call<C: Command>(&mut self, cmd: C) -> Result<C::Response> {
        let id = self.send(&cmd)?;
        loop {
            let received = self.receive().await.inspect_err(|e| {
                if e.is::<CanceledPage>() && cmd.identifier().as_ref() == "Fetch.continueRequest" {
                    self.interrupted_continue = Some(id);
                }
            })?;
            if let Some(r) = received
                && r.id == id
            {
                return C::response_from_value(r.result.context("Missing Chrome result")?)
                    .map_err(|_| anyhow::anyhow!("Unexpected Chrome response"));
            }
        }
    }
    async fn attach(&mut self, id: TargetId) -> Result<()> {
        let mut request = target::AttachToTargetParams::new(id);
        request.flatten = Some(true);
        self.tab = Some(self.call(request).await?.session_id);
        Ok(())
    }
    pub(super) async fn read_open_ranking(&mut self) -> Result<(Value, Vec<String>)> {
        timeout(Duration::from_secs(20), self.inspect_ranking()).await?
    }
    async fn inspect_ranking(&mut self) -> Result<(Value, Vec<String>)> {
        let mut targets = self
            .call(target::GetTargetsParams { filter: None })
            .await?
            .target_infos
            .into_iter()
            .filter(|t| {
                t.r#type == "page" && t.url == queue::TRIAL && t.browser_context_id == self.context
            });
        let page = targets.next().context("Missing open ranking tab")?;
        ensure!(targets.next().is_none(), "Duplicate ranking tab");
        self.attach(page.target_id).await?;
        let script = format!(
            "location.href==={} && ({})==='signed' ? ({}) : null",
            json!(queue::TRIAL),
            capture::ACCESS,
            capture::VISIBLE
        );
        let result = self.call(expression(script)).await;
        let session_id = self.tab.take();
        self.call(target::DetachFromTargetParams { session_id })
            .await?;
        let view = result?.result.value.context("Missing rendered ranking")?;
        eprintln!(
            "Open ranking | page {} | visible rows {} | next {}",
            view.get("page").and_then(Value::as_u64).unwrap_or(0),
            view.get("rows")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            view.get("next").and_then(Value::as_bool).unwrap_or(false)
        );
        let (mut receipt, links) = capture::parse(queue::TRIAL, "", &view)?;
        eprintln!(
            "Parsed {} rows and {} marks",
            receipt
                .get("rows")
                .and_then(Value::as_array)
                .map_or(0, Vec::len),
            receipt
                .get("marks")
                .and_then(Value::as_array)
                .map_or(0, Vec::len)
        );
        validate(&mut receipt)?;
        let obj = receipt.as_object_mut().context("Missing ranking receipt")?;
        obj.insert("capture_source".into(), json!("open_signed_tab"));
        obj.insert("observed_at".into(), json!(chrono::Utc::now()));
        Ok((receipt, links))
    }
    async fn track_options(&mut self) -> Result<Value> {
        let mut options = std::collections::BTreeMap::new();
        let mut positions = std::collections::BTreeSet::new();
        let mut panel = std::collections::BTreeSet::new();
        let mut size = 0_usize;
        let mut complete = false;
        let mut opened = false;
        for step in 0..300 {
            let script = format!(
                r#"(()=>{{
                if(location.href!=={}||({})!=='signed')return null;
                const visible=n=>!!n?.getClientRects().length;
                const search=document.querySelector('input[role="combobox"]');
                if(!visible(search))return null;
                let list=document.querySelector('[role="listbox"]');
                if({step}===0){{
                  if(visible(list))return {{opened:false}};
                  search.focus({{preventScroll:true}});
                  search.dispatchEvent(new MouseEvent("mousedown",{{button:0,bubbles:true,cancelable:true}}));
                  search.dispatchEvent(new MouseEvent("mouseup",{{button:0,bubbles:true,cancelable:true}}));
                  if(!visible(document.querySelector('[role="listbox"]')))search.click();
                  return {{opened:true}};
                }}
                if(!visible(list))return {step}<20?{{waiting:true}}:null;
                const pane=[list,...list.querySelectorAll('*')].find(x=>visible(x)&&x.scrollHeight>x.clientHeight+1&&/auto|scroll/.test(getComputedStyle(x).overflowY))||list;
                if({step}===1){{pane.scrollTop=0;return {{}}}}
                const options=[...list.querySelectorAll('[role="option"]')].filter(visible).map(x=>{{
                   const a=x.querySelector('a[href]')||x.closest('a[href]');
                   return [x.innerText.trim().replace(/\s+/g,' '),x.getAttribute('value'),a?.origin===location.origin?a.pathname:null,x.getAttribute('aria-posinset'),x.getAttribute('aria-setsize')];
                }});
                const labels=list.innerText.split(/\n+/).map(t=>t.trim()).filter(Boolean);
                const end=pane.scrollTop+pane.clientHeight>=pane.scrollHeight-1;
                if(!end)pane.scrollTop+=Math.max(40,Math.floor(pane.clientHeight*0.4));
                return {{options,end,labels}};
            }})()"#,
                json!(queue::TRIAL),
                capture::ACCESS
            );
            let Some(view) = self
                .call(expression(script))
                .await?
                .result
                .value
                .filter(|r| !r.is_null())
            else {
                break;
            };
            if step == 0 {
                opened = view.get("opened") == Some(&json!(true));
            }
            panel.extend(
                view.get("labels")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            if let Some(rows) = view.get("options").and_then(Value::as_array) {
                for item in rows {
                    if let Some(label) = item.get(0).and_then(Value::as_str) {
                        if let (Some(i), Some(n)) = (
                            item.get(3).and_then(Value::as_str),
                            item.get(4).and_then(Value::as_str),
                        ) {
                            positions.insert(i.parse::<usize>()?);
                            size = size.max(n.parse::<usize>()?);
                        }
                        options.insert(label.to_string(), item.clone());
                    }
                }
                if view.get("end") == Some(&json!(true)) {
                    complete = true;
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(110)).await;
        }
        if opened {
            self.call(expression(format!(r#"(()=>{{if(location.href==={}&&document.querySelector('[role="listbox"]')){{const input=document.querySelector('input[role="combobox"]');input?.dispatchEvent(new KeyboardEvent('keydown',{{key:'Escape',code:'Escape',bubbles:true}}));input?.blur()}}}})()"#,json!(queue::TRIAL)))).await?;
        }
        Ok(
            json!({"end":complete,"panel":panel,"size":size,"positions":positions,"rows":options.into_values().collect::<Vec<_>>()}),
        )
    }
    pub(super) async fn directories(&mut self) -> Result<Value> {
        let pages = self
            .call(target::GetTargetsParams { filter: None })
            .await?
            .target_infos;
        let mut result = Vec::new();
        let current_context = self.context.clone();
        for page in pages.into_iter().filter(|p| {
            p.r#type == "page"
                && p.browser_context_id == current_context
                && queue::route(&p.url)
                && p.url.contains("/rankings/list/")
        }) {
            self.attach(page.target_id).await?;
            let script = format!(
                r#"(()=>{{
                if(({})!=='signed')return null;
                const visible=n=>!!n?.getClientRects().length;
                const text=n=>n.innerText.trim().replace(/\s+/g,' ');
                const all=s=>[...document.querySelectorAll(s)].filter(visible);
                return {{
                sport:location.pathname.split('/')[1],
                groups:all('button').map(text).filter(s=>/^(Standard|Unified|Ambulatory|Wheelchair|Relay Split)$/.test(s)),
                inputs:all('[role="combobox"]').map(e=>[e.tagName,e.placeholder]),
                selects:all('select').map(e=>[e.id,e.options.length, [...e.options].filter(x=>(e.id==='distance'||e.id==='')).map(x=>[text(x),x.value])]),
                links:all('a[href*="/rankings/list/"]').filter(a=>a.origin===location.origin).map(a=>a.pathname).slice(0,5),
                options:all('[role="option"]').map(text).slice(0,10)
                }};
            }})()"#,
                capture::ACCESS
            );
            let mut response = self.call(expression(script)).await?.result.value;
            if page.url == queue::TRIAL
                && let Some(ref mut row) = response
            {
                row["events"] = self.track_options().await?;
            }
            let session_id = self.tab.take();
            self.call(target::DetachFromTargetParams { session_id })
                .await?;
            result.push(response);
        }
        Ok(json!(result))
    }
    async fn check_owned_browser(&mut self) -> Result<()> {
        let mut pages = self
            .call(target::GetTargetsParams { filter: None })
            .await?
            .target_infos
            .into_iter()
            .filter(|t| t.r#type == "page");
        let blank = pages.next().context("No dedicated blank page")?;
        ensure!(
            blank.url == "about:blank" && pages.next().is_none(),
            "Dedicated browser must start blank"
        );
        self.context = Some(
            blank
                .browser_context_id
                .context("Missing browser context")?,
        );
        let id = self.create_owned().await?;
        self.prepare_tab(id.clone()).await?;
        self.close_owned(id).await?;
        eprintln!("Owned headless browser verified on blank page");
        Ok(())
    }
    async fn check_tab(&mut self) -> Result<()> {
        let mut pages = self
            .call(target::GetTargetsParams { filter: None })
            .await?
            .target_infos
            .into_iter()
            .filter(|t| t.r#type == "page" && t.url == queue::TRIAL);
        let hit = pages.next().context("Leave page 79 open in LPrior11")?;
        ensure!(pages.next().is_none(), "Multiple page 79 tabs");
        self.context = Some(hit.browser_context_id.context("No profile context")?);
        self.attach(hit.target_id).await?;
        let script = format!(
            "location.href==={} && ({})",
            json!(queue::TRIAL),
            capture::ACCESS
        );
        let account = self.call(expression(script)).await?.result.value;
        let session_id = self.tab.take();
        self.call(target::DetachFromTargetParams { session_id })
            .await?;
        ensure!(
            account.as_ref().and_then(Value::as_str) == Some("signed"),
            "Page 79 not signed in or challenged"
        );
        Ok(())
    }
    async fn prepare_tab(&mut self, id: TargetId) -> Result<()> {
        self.attach(id).await?;
        self.call(page::EnableParams::default()).await?;
        self.call(network::EnableParams::default()).await?;
        self.call(network::SetBlockedUrLsParams {
            url_patterns: Some(
                ["ws://*/*", "wss://*/*", "ws://*:*/*", "wss://*:*/*"]
                    .map(|s| network::BlockPattern::new(s, true))
                    .to_vec(),
            ),
        })
        .await?;
        self.call(realtime_policy()).await?;
        let test = self
            .call(expression(format!(
                "location.href==='about:blank' && ({REALTIME_OFF})"
            )))
            .await?;
        check_preflight(test.result.value.as_ref())?;
        eprintln!("Verified real-time connections disabled on owned blank tab");
        self.call(web_requests()).await?;
        Ok(())
    }
    async fn navigate(&mut self, id: TargetId, url: &str) -> Result<()> {
        self.prepare_tab(id).await?;
        self.navigation = Some(self.send(&page::NavigateParams::new(url))?);
        Ok(())
    }
    async fn dispatch(&mut self, now: Instant, progress: &mut Instant) -> Result<bool> {
        if let Some(key) = self.gate.decoration() {
            self.call(fetch::FailRequestParams::new(
                key,
                network::ErrorReason::BlockedByClient,
            ))
            .await?;
            return Ok(true);
        }
        let shared = self.budget.clone();
        let mut permit = if let Some(budget) = &shared {
            budget.check()?;
            if !self.gate.ready(now) {
                return Ok(false);
            }
            let slot = budget.permit();
            tokio::pin!(slot);
            Some(loop {
                tokio::select! {
                    grant=&mut slot=>break grant?,
                    event=self.receive()=>drop(event?),
                }
            })
        } else {
            None
        };
        if shared.is_some() && !self.gate.ready(Instant::now()) {
            return Ok(false);
        }
        if self.gate.confirm_before_release() {
            let signed = self
                .call(expression(format!("({})", capture::ACCESS)))
                .await?
                .result
                .value;
            ensure!(
                signed.as_ref().and_then(Value::as_str) == Some("signed"),
                "Signed access required before pending XHR"
            );
            if !self.gate.ready(Instant::now()) {
                return Ok(false);
            }
        }
        if let Some(key) = self.gate.release(Instant::now())? {
            let continued = self.call(fetch::ContinueRequestParams::new(key)).await;
            *progress = Instant::now();
            if let Some(grant) = permit.take() {
                Budget::acknowledge(grant, *progress)?;
            }
            drop(permit);
            self.gate.acknowledge(*progress)?;
            {
                eprintln!(
                    "{} | released {} requests | {}",
                    chrono::Utc::now(),
                    self.gate.count,
                    self.gate.active_kind
                );
            }
            continued?;
        }

        Ok(false)
    }
    fn report(&self, rendering: &RenderState, rows: usize) {
        eprintln!(
            "{} | waiting | released {} | active {} | pending {} | signed {} | rows {}",
            chrono::Utc::now(),
            self.gate.count,
            if self.gate.between_requests() {
                "none"
            } else {
                self.gate.active_kind.as_str()
            },
            self.gate.pending_count(),
            rendering.signal == "signed",
            rows
        );
    }
    async fn settle_before_click(&mut self) -> Result<()> {
        self.gate.begin_pagination()?;
        let script = expression(format!("({})", capture::ACCESS));
        let signal = self.call(script).await?.result.value;
        ensure!(
            signal.as_ref().and_then(Value::as_str) == Some("signed"),
            "Signed access required before pagination"
        );
        let mut progress = Instant::now();
        loop {
            if self.gate.can_advance() {
                match timeout(Duration::from_millis(160), self.receive()).await {
                    Ok(event) => {
                        drop(event?);
                        continue;
                    }
                    Err(_) => break,
                }
            }
            if self.dispatch(Instant::now(), &mut progress).await? {
                continue;
            }
            if let Ok(result) = timeout(Duration::from_millis(40), self.receive()).await {
                drop(result?);
            }
        }
        if self.gate.count > 0 {
            eprintln!("Settled {} requests before pagination", self.gate.count);
        }
        self.gate.advance()
    }
    async fn open_ranking(
        &mut self,
        id: TargetId,
        url: &str,
        prior: Option<&Ranking>,
    ) -> Result<()> {
        if let Some(last) = prior {
            timeout(Duration::from_secs(45), self.settle_before_click())
                .await
                .context("Pending work before pagination timed out")??;
            let clicked = self.call(expression(last.advance()?)).await?.result.value;
            ensure!(
                clicked == Some(json!(true)),
                "Expected signed page control unavailable"
            );
        } else {
            self.navigate(id, url).await?;
        }
        Ok(())
    }
    async fn render(
        &mut self,
        id: TargetId,
        url: &str,
        state: &str,
        prior: Option<&Ranking>,
    ) -> Result<(Value, Vec<String>)> {
        self.open_ranking(id, url, prior).await?;
        let source = prior.map_or(url, |p| p.url.as_str());
        let script = format!(
            "(()=>{{const expected=location.href==={};if(!expected&&location.href!=={})return ['outside',document.readyState,null];if(!({REALTIME_OFF}))return ['realtime-enabled',document.readyState,null];const signal=({});return [signal,document.readyState,expected&&signal==='signed'?({}):null]}})()",
            json!(url),
            json!(source),
            capture::ACCESS,
            capture::VISIBLE
        );

        let mut no_results = None;
        let mut inspected = None;
        let mut rendering = RenderState::default();
        let mut last_rows = None;
        let mut reported = None;
        let mut progress = Instant::now();
        loop {
            let now = Instant::now();
            if self.dispatch(now, &mut progress).await? {
                continue;
            }
            if progress.elapsed() >= Duration::from_secs(30) {
                self.report(&rendering, last_rows.as_ref().map_or(0, Vec::len));
                progress = Instant::now();
            }
            if self.navigation.is_none()
                && inspected.is_none_or(|t| {
                    now.duration_since(t)
                        >= Duration::from_millis(if prior.is_some() { 90 } else { 800 })
                })
            {
                inspected = Some(now);
                if prior.is_some()
                    && !self.gate.data_settled()
                    && last_rows.is_none()
                    && progress.elapsed() < Duration::from_millis(650)
                {
                    continue;
                }
                let snapshot = self
                    .call(expression(script.clone()))
                    .await?
                    .result
                    .value
                    .context("Missing document")?;
                let signed = rendering.inspect(&snapshot, &self.gate, now)?;
                self.gate.signed_at =
                    (signed && snapshot.get(2).is_some_and(Value::is_object)).then_some(now);
                let rows = snapshot.pointer("/2/rows").and_then(Value::as_array);
                if let Some(gap) = ranking_gap(
                    &snapshot,
                    url,
                    signed && prior.is_none() && self.gate.idle(),
                    now,
                    &mut no_results,
                ) {
                    return Ok((gap, vec![]));
                }
                let complete = full_ranking(signed, url, &snapshot)
                    || (prior.is_some() && signed && rows.is_some_and(|r| !r.is_empty()));
                if rows.is_some_and(|v| !v.is_empty()) && reported != rows.map(Vec::len) {
                    reported = rows.map(Vec::len);
                    eprintln!(
                        "Visible rows {} | page {:?}",
                        rows.map_or(0, Vec::len),
                        snapshot.pointer("/2/page").and_then(Value::as_u64)
                    );
                }
                let stable = complete && last_rows.as_ref() == rows;
                last_rows = if complete { rows.cloned() } else { None };
                if signed
                    && (prior.is_none() || stable)
                    && (self.gate.idle() || (stable && self.gate.data_settled()))
                    && snapshot.pointer("/2/rows/0").is_some()
                {
                    let (mut receipt, links) =
                        capture::parse(url, state, snapshot.get(2).context("No data")?)?;
                    if prior.is_some_and(|last| identifiers(&receipt) == last.previous) {
                        ensure!(
                            progress.elapsed() < Duration::from_secs(8),
                            "Stale ranking after pagination"
                        );
                        continue;
                    }
                    mark_source(&mut receipt, prior.is_some())?;
                    return Ok((receipt, links));
                }
            }
            if let Ok(result) = timeout(Duration::from_millis(40), self.receive()).await {
                drop(result?);
            }
        }
    }
    pub(super) fn next_url(&self) -> Option<String> {
        self.warm.as_ref().map(|r| r.next.clone())
    }
    pub(super) fn continues(&self, url: &str) -> bool {
        self.warm.as_ref().is_some_and(|page| page.next == url)
    }
    async fn close_owned(&mut self, id: TargetId) -> Result<()> {
        self.tab = None;
        self.navigation = None;
        timeout(
            Duration::from_secs(15),
            self.call(target::CloseTargetParams::new(id)),
        )
        .await??;
        Ok(())
    }
    async fn create_owned(&mut self) -> Result<TargetId> {
        ensure!(self.tab.is_none(), "Another target attached");
        let mut create = target::CreateTargetParams::new("about:blank");
        create.browser_context_id = self.context.clone();
        create.background = Some(true);
        self.opened = Instant::now();
        self.gate = Gate::for_tab(self.budget.is_some());
        // Retain a full pacing interval even across a page or process change.
        if self.budget.is_none() {
            self.gate.acknowledge(Instant::now())?;
        }
        Ok(timeout(Duration::from_secs(15), self.call(create))
            .await??
            .target_id)
    }
    async fn render_ranking(
        &mut self,
        id: &mut TargetId,
        url: &str,
        state: &str,
        prior: Option<&Ranking>,
    ) -> Result<(Value, Vec<String>)> {
        let result = self.render(id.clone(), url, state, prior).await;
        let (Some(last), Err(error)) = (prior, &result) else {
            return result;
        };
        if !error.is::<CanceledPage>() || last.next != url || !url.contains("/rankings/list/") {
            return result;
        }
        let budget = self.budget.clone().context("Shared pacing required")?;
        budget.check()?;
        tokio::time::sleep(Duration::from_millis(800)).await;
        let signed = self
            .call(expression(format!(
                "[{},{}].includes(location.href) && ({})==='signed'",
                json!(last.url),
                json!(url),
                capture::ACCESS
            )))
            .await?
            .result
            .value;
        ensure!(
            signed == Some(json!(true)),
            "Signed ranking required after browser cancellation"
        );
        budget.check()?;
        let spent = self.gate.count;
        eprintln!(
            "Chrome canceled an operation on a signed ranking. Loading the same ranking once"
        );
        self.close_owned(id.clone()).await?;
        self.gate.count = 0;
        self.gate.prior_releases = spent;
        let fresh = self.create_owned().await;
        self.gate.prior_releases = spent;
        *id = fresh?;
        let (receipt, links) = self.render(id.clone(), url, state, None).await?;
        verify_reloaded(&receipt, last)?;
        eprintln!("Verified fresh ranking after Chrome cancellation");
        Ok((receipt, links))
    }
    pub(super) async fn collect(
        &mut self,
        url: &str,
        state: &str,
        count: &mut i32,
    ) -> Result<(Value, Vec<String>)> {
        ensure!(
            queue::route(url) && self.context.is_some(),
            "Invalid request"
        );
        if !self.continues(url)
            && let Some(old) = self.warm.take()
        {
            self.close_owned(old.id).await?;
        }
        let prior = self.warm.take();
        let mut id = match &prior {
            Some(last) => last.id.clone(),
            None => self.create_owned().await?,
        };
        let result = timeout(
            Duration::from_mins(10),
            self.render_ranking(&mut id, url, state, prior.as_ref()),
        )
        .await;
        if !matches!(&result, Ok(Ok(_)))
            && let Some(budget) = &self.budget
        {
            budget.stop();
        }
        if prior.is_none() && self.budget.is_some() && matches!(&result, Ok(Ok(_))) {
            self.opened = Instant::now();
        }
        *count = self.gate.count.saturating_add(self.gate.prior_releases);
        if let Ok(Ok((receipt, links))) = &result
            && receipt.get("kind") == Some(&json!("ranking"))
            && receipt.get("next_page").is_some_and(Value::is_u64)
            && self.opened.elapsed() < Duration::from_mins(11)
            && let Some(next) = links.first()
            && queue::route(next)
        {
            self.warm = Some(Ranking {
                id,
                url: url.to_owned(),
                next: next.clone(),
                previous: identifiers(receipt),
            });
        } else if let Ok(Ok((receipt, _))) = &result
            && url.contains("/TrackAndField/rankings/list/")
            && receipt.get("next_page") == Some(&Value::Null)
            && receipt.get("kind") == Some(&json!("ranking"))
        {
            let sport = if receipt.get("competition") == Some(&json!("indoor")) {
                "Indoor"
            } else {
                "Outdoor"
            };
            self.menu = Some((id, url.to_owned(), sport.to_owned()));
        } else {
            self.close_owned(id).await?;
        }
        result.context("Page deadline")?
    }
}

pub(super) fn validate(receipt: &mut Value) -> Result<()> {
    let rows = receipt
        .get("rows")
        .and_then(Value::as_array)
        .context("Missing ranking")?;
    let skipped = receipt
        .get("rows_skipped")
        .and_then(Value::as_u64)
        .context("Missing counts")?;
    ensure!(
        receipt.get("url") == Some(&json!(queue::TRIAL))
            && receipt.get("season") == Some(&json!(2026))
            && receipt.get("next_page") == Some(&json!(80))
            && receipt
                .get("heading")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("100 Meters"))
            && rows.len() >= 99
            && u64::try_from(rows.len())?.checked_add(skipped) == Some(100)
            && receipt
                .get("marks")
                .and_then(Value::as_array)
                .is_some_and(|m| m.len() == rows.len()),
        "Page 79 failed validation"
    );
    receipt
        .as_object_mut()
        .context("Missing receipt")?
        .insert("verified_trial".into(), json!(true));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn given_a_new_tab_when_real_time_controls_are_missing_then_deny_navigation() -> Result<()> {
        let cmd = realtime_policy();
        assert_eq!(cmd.run_immediately, Some(true));
        assert_eq!(cmd.world_name, None);
        for value in [
            None,
            Some(json!(null)),
            Some(json!(false)),
            Some(json!("true")),
        ] {
            assert!(check_preflight(value.as_ref()).is_err());
        }
        check_preflight(Some(&json!(true)))?;
        assert!(
            RenderState::default()
                .inspect(
                    &json!(["realtime-enabled", "complete", null]),
                    &Gate::default(),
                    Instant::now()
                )
                .is_err()
        );
        Ok(())
    }
    #[test]
    fn given_a_fresh_load_when_the_previous_ranking_is_repeated_then_reject_it() {
        let last = Ranking {
            id: TargetId::new("owned"),
            url: "one".into(),
            next: "two".into(),
            previous: vec!["123".into()],
        };
        for (url, id, valid) in [
            ("one", "234", false),
            ("two", "123", false),
            ("two", "234", true),
        ] {
            let fresh = json!({"kind":"ranking","url":url,"rows":[["rank",id]]});
            assert_eq!(verify_reloaded(&fresh, &last).is_ok(), valid);
        }
        assert!(verify_reloaded(&json!({"kind":"ranking","url":"two","rows":[]}), &last).is_err());
    }
    #[test]
    fn given_a_signed_empty_list_when_stable_then_review_only_a_first_page() -> Result<()> {
        let mut since = None;
        let start = Instant::now();
        let later = start
            .checked_add(Duration::from_secs(6))
            .context("clock range")?;
        let page = json!(["signed","complete",{"unavailable":true}]);
        let url = queue::TRIAL.replace("&page=79", "");
        assert_eq!(ranking_gap(&page, &url, true, start, &mut since), None);
        assert_eq!(
            ranking_gap(&page, &url, true, later, &mut since).context("missing review")?["kind"],
            "ranking-gap"
        );
        assert_eq!(
            ranking_gap(&page, queue::TRIAL, true, later, &mut since),
            None
        );
        assert_eq!(ranking_gap(&page, &url, false, later, &mut since), None);
        assert!(since.is_none());
        Ok(())
    }
    #[test]
    fn given_paginated_results_when_only_marks_change_then_identify_stale_table() {
        let a = json!({"rows":[["A","123","1"],["B","456","2"]]});
        let b = json!({"rows":[["A","123","2"],["B","456","2"]]});
        let c = json!({"rows":[["B","456","2"],["C","789","2"]]});
        assert_eq!(identifiers(&a), ["123", "456"]);
        assert_eq!(identifiers(&a), identifiers(&b));
        assert_ne!(identifiers(&a), identifiers(&c));
    }
    #[test]
    fn given_owned_tab_when_intercepting_then_pace_every_web_resource_and_leave_local_files_to_chrome()
     {
        let options = serde_json::to_value(web_requests()).unwrap();
        assert_eq!(
            options,
            json!({"patterns":[{"urlPattern":"http://*","requestStage":"Request"},{"urlPattern":"https://*","requestStage":"Request"}]})
        );
    }
    #[test]
    fn given_101_visible_rankings_when_stable_then_accept_the_extra_result_and_require_continuation()
    -> Result<()> {
        let url = queue::XC_REVIEW;
        let rows: Vec<_> = (1..=101)
            .map(|i| {
                json!([
                    "Alex Example",
                    format!("/athlete/{i}/cross-country"),
                    "North",
                    "/team/75/cross-country",
                    "11",
                    "20:33.5",
                    format!("/result/{i}")
                ])
            })
            .collect();
        let mut snapshot = json!(["signed","interactive",{"page":40,"headings":["2026 High School Cross Country Performance List | 5,000 Meters"],"rows":rows,"next":true}]);
        assert!(full_ranking(true, url, &snapshot));
        assert!(!full_ranking(false, url, &snapshot));
        let mut loading = snapshot.clone();
        loading[2]["headings"] = json!(["2026 High School"]);
        assert!(!full_ranking(true, url, &loading));
        loading[2]["headings"] = snapshot[2]["headings"].clone();
        loading[2]["rows"] = json!(vec![
            json!([
                "runner",
                "/athlete/1",
                "team",
                "/team/1",
                "11",
                "",
                ""
            ]);
            101
        ]);
        assert!(!full_ranking(true, url, &loading));
        let (value, links) = capture::parse(url, "", &snapshot[2])?;
        assert_eq!(value["rows"].as_array().map(Vec::len), Some(101));
        assert_eq!(value["marks"].as_array().map(Vec::len), Some(101));
        assert_eq!(links, [url.replace("page=40", "page=41")]);
        snapshot[2]["next"] = json!(false);
        assert!(!full_ranking(true, url, &snapshot));
        snapshot[2]["next"] = json!(true);
        snapshot[2]["rows"] = json!(&rows[..99]);
        assert!(!full_ranking(true, url, &snapshot));
        Ok(())
    }
    #[test]
    fn given_header_during_loading_when_access_settles_then_only_signed_content_can_be_read()
    -> Result<()> {
        let mut state = RenderState::default();
        let gate = Gate::default();
        let now = Instant::now();
        assert!(!state.inspect(&json!(["header:sign in", "loading"]), &gate, now)?);
        assert!(!state.inspect(&json!(["unknown", "interactive"]), &gate, now)?);
        assert!(state.inspect(&json!(["signed", "complete"]), &gate, now)?);
        for value in [
            "notice:rate limit",
            "notice:please wait and try again",
            "password-form",
            "restricted-rows",
            "captcha-frame",
            "outside",
            "notice:sign in to continue",
        ] {
            let err = state
                .inspect(&json!([value, "loading"]), &gate, now)
                .expect_err("block");
            assert_eq!(err.to_string(), format!("Access stopped: {value}"));
        }
        Ok(())
    }
    #[test]
    fn given_invalid_browser_metadata_when_connecting_then_reject_nonlocal_destinations()
    -> Result<()> {
        assert_eq!(
            endpoint("9222\n/devtools/browser/1234-abcd")?,
            "ws://127.0.0.1:9222/devtools/browser/1234-abcd"
        );
        for bad in [
            "0\n/devtools/browser/abc",
            "9222\nhttps://example.com",
            "9222\n/devtools/browser/abc?key=1",
            "9222\n/devtools/browser/../other",
        ] {
            assert!(endpoint(bad).is_err());
        }
        Ok(())
    }
    #[test]
    fn given_page_79_when_validating_then_require_complete_table_marks_and_pagination() -> Result<()>
    {
        let mut rows = (1..100)
            .map(|n| {
                json!([
                    "Alex Example",
                    format!("/athlete/{n}/track-and-field"),
                    "East",
                    "/team/12/track",
                    "10",
                    "13.31",
                    format!("/result/{n}")
                ])
            })
            .collect::<Vec<_>>();
        rows.push(json!([
            "Alex Example",
            "/athlete/100/track-and-field",
            "",
            "",
            "10",
            "",
            ""
        ]));
        let view = json!({"page":79,"headings":["2026 High School Top 100 Track & Field Performance List | 100 Meters"],"rows":rows,"next":true});
        let (mut receipt, links) = capture::parse(queue::TRIAL, "", &view)?;
        validate(&mut receipt)?;
        assert_eq!(receipt["rows_skipped"], 1);
        assert_eq!(
            receipt["marks"][0],
            json!(["1", "13.31", "/result/1", "10"])
        );
        assert_eq!(links, [queue::TRIAL.replace("page=79", "page=80")]);
        receipt["marks"] = json!([]);
        assert!(validate(&mut receipt).is_err());
        Ok(())
    }
}
