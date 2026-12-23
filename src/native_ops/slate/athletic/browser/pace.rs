pub(super) const WIRE: std::time::Duration = std::time::Duration::from_millis(2000);
use anyhow::{Context, Result, bail, ensure};
use chromiumoxide::{
    Method,
    types::{EventMessage, MethodId},
};
use serde::Deserialize;
use std::collections::VecDeque;
use tokio::time::Instant;

#[derive(Deserialize, Debug, Default)]
struct Headers {
    #[serde(
        rename = "retry-after",
        alias = "Retry-After",
        alias = "Retry-after",
        default
    )]
    retry: Option<serde::de::IgnoredAny>,
    #[serde(
        rename = "www-authenticate",
        alias = "WWW-Authenticate",
        alias = "Www-Authenticate",
        default
    )]
    challenge: Option<serde::de::IgnoredAny>,
}
#[derive(Deserialize, Debug, Default)]
struct Reply {
    #[serde(default, deserialize_with = "static_destination")]
    url: Asset,
    status: Option<u16>,
    #[serde(default)]
    headers: Headers,
}
#[derive(Deserialize, Debug, Default)]
struct Destination {
    #[serde(default, deserialize_with = "static_destination")]
    url: Asset,
    #[serde(default)]
    method: String,
}
#[derive(PartialEq, Eq, Debug, Default, Clone, Copy)]
enum Asset {
    #[default]
    Denied,
    Restricted,
    SameSiteScript,
    SameOrigin,
    Publisher,
    Realtime,
    Identity,
    Https,
    BrowserLocal,
}
fn static_destination<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<Asset, D::Error> {
    let raw = String::deserialize(de)?;
    if raw.starts_with("chrome-extension://") || raw.starts_with("data:") {
        return Ok(Asset::BrowserLocal);
    }
    let Ok(u) = url::Url::parse(&raw) else {
        return Ok(Asset::Denied);
    };
    let path = u.path().to_ascii_lowercase();
    let https = u.scheme() == "https"
        && u.username().is_empty()
        && u.password().is_none()
        && u.port().is_none()
        && u.domain().is_some_and(|d| {
            d.contains('.')
                && d.rsplit('.')
                    .next()
                    .is_some_and(|tld| !tld.eq_ignore_ascii_case("local"))
        });
    if !https {
        return Ok(Asset::Denied);
    }
    if u.domain()
        .is_some_and(|d| d == "challenges.cloudflare.com" || d.contains("captcha"))
    {
        return Ok(Asset::Restricted);
    }
    if [
        "login",
        "signin",
        "sign-in",
        "captcha",
        "auth/",
        "password",
        "blocked",
        "denied",
        "subscribe",
    ]
    .iter()
    .any(|word| path.contains(word))
    {
        return Ok(Asset::Restricted);
    }
    if u.domain() == Some("www.athletic.net")
        && std::path::Path::new(&path)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("js"))
    {
        return Ok(Asset::SameSiteScript);
    }
    Ok(if path.contains("challenge") {
        Asset::Restricted
    } else if u.domain() == Some("firestore.googleapis.com")
        && path == "/google.firestore.v1.firestore/listen/channel"
    {
        Asset::Realtime
    } else if matches!(
        u.domain(),
        Some("identitytoolkit.googleapis.com" | "securetoken.googleapis.com")
    ) {
        Asset::Identity
    } else if u.domain() == Some("www.athletic.net") {
        Asset::SameOrigin
    } else if u.domain().is_some_and(|d| {
        d.ends_with(".athletic.net")
            || d == "athletic.net"
            || d.split('.')
                .any(|s| s.starts_with("athleticnet") || s.starts_with("athletic-net"))
            || d.ends_with(".gstatic.com")
            || d.ends_with(".googleapis.com")
            || d.ends_with(".firebaseapp.com")
            || d.ends_with(".cloudflare.com")
            || d.ends_with(".cloudflareinsights.com")
            || d.ends_with(".recaptcha.net")
    }) {
        Asset::Publisher
    } else {
        Asset::Https
    })
}
#[derive(Debug, Default)]
enum DestinationClass {
    Loopback,
    Extension,
    Publisher,
    Other,
    #[default]
    Unknown,
}
fn transport_class<'de, D: serde::Deserializer<'de>>(
    de: D,
) -> std::result::Result<DestinationClass, D::Error> {
    let raw = String::deserialize(de)?;
    if raw.starts_with("chrome-extension://") {
        return Ok(DestinationClass::Extension);
    }
    Ok(
        match url::Url::parse(&raw)
            .ok()
            .as_ref()
            .and_then(url::Url::host_str)
        {
            Some("127.0.0.1" | "localhost" | "[::1]") => DestinationClass::Loopback,
            Some(d) if d == "athletic.net" || d.ends_with(".athletic.net") => {
                DestinationClass::Publisher
            }
            Some(_) => DestinationClass::Other,
            None => DestinationClass::Unknown,
        },
    )
}
#[derive(Deserialize, Debug)]
struct Initiator {
    stack: Option<Stack>,
}
#[derive(Deserialize, Debug)]
struct Stack {
    #[serde(rename = "callFrames", default)]
    frames: Vec<Origin>,
}
#[derive(Deserialize, Debug)]
struct Origin {
    #[serde(default, deserialize_with = "transport_class")]
    url: DestinationClass,
}
#[derive(Deserialize, Debug, Default)]
#[serde(rename_all = "camelCase", default)]
struct Fields {
    initiator: Option<Initiator>,
    #[serde(default, deserialize_with = "transport_class")]
    url: DestinationClass,
    request_id: Option<String>,
    network_id: Option<String>,
    frame_id: Option<String>,
    resource_type: Option<String>,
    #[serde(rename = "type")]
    kind: Option<String>,
    request: Destination,
    error_text: Option<String>,
    canceled: bool,
    blocked_reason: Option<String>,
    cors_error_status: Option<serde::de::IgnoredAny>,
    response: Option<Reply>,
    redirect_response: Option<Reply>,
    status_code: Option<u16>,
    headers: Headers,
}
#[derive(Deserialize, Debug)]
#[serde(rename_all = "camelCase")]
pub(super) struct Event {
    method: String,
    session_id: Option<String>,
    #[serde(default)]
    params: Fields,
}
impl Method for Event {
    fn identifier(&self) -> MethodId {
        self.method.clone().into()
    }
}
impl EventMessage for Event {
    fn session_id(&self) -> Option<&str> {
        self.session_id.as_deref()
    }
}
struct Paused {
    queued_at: Instant,
    id: String,
    network: String,
    kind: String,
    asset: Asset,
    options: bool,
}
impl Paused {
    fn subscription(&self) -> bool {
        self.asset == Asset::Realtime
            && matches!(self.kind.as_str(), "XHR" | "Fetch")
            && !self.options
    }
    fn deferred(&self) -> bool {
        self.subscription()
            || (self.kind == "Document" && matches!(self.asset, Asset::Https | Asset::Publisher))
    }
    fn priority(&self) -> u8 {
        match self.kind.as_str() {
            "Document" | "Preflight" => 0,
            _ if self.options => 0,
            "Image" | "Media" | "Font" | "Ping" | "Manifest" => 4,
            "XHR" | "Fetch" if matches!(self.asset, Asset::Identity | Asset::Restricted) => 0,
            "XHR" | "Fetch" if self.asset == Asset::SameOrigin => 1,
            _ => 2,
        }
    }
}
#[derive(Default, PartialEq, Eq)]
enum Pagination {
    #[default]
    Initial,
    Preparing,
    Active,
    AwaitingReplacement,
    Replaced,
}
#[derive(Debug)]
pub(super) struct CanceledPage;

impl std::fmt::Display for CanceledPage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Chrome canceled an unanswered pagination XHR")
    }
}

impl std::error::Error for CanceledPage {}

#[derive(Default)]
struct ReloadEvidence {
    withdrawn: bool,
    access: bool,
    data: bool,
}
#[derive(Default)]
pub(super) struct Gate {
    shared: bool,
    pending: VecDeque<Paused>,
    pub(super) active_kind: String,
    active: Option<String>,
    active_asset: Asset,
    replied: bool,
    reload: ReloadEvidence,
    pub(super) signed_at: Option<Instant>,
    pub(super) prior_releases: i32,
    pagination: Pagination,
    before_click: i32,
    redirects: u8,
    next: Option<Instant>,
    pub(super) document: bool,
    main_frame: Option<String>,
    pub(super) count: i32,
}
fn check(code: u16, headers: &Headers) -> Result<()> {
    ensure!(
        headers.retry.is_none(),
        "Retry-After received. Dispatch stopped"
    );
    ensure!(
        !matches!(code, 401 | 403 | 407 | 408 | 425 | 429 | 500..=599),
        "Access stopped by HTTP {code}"
    );
    Ok(())
}
fn transport_reason(error: Option<&str>) -> &str {
    error
        .filter(|s| {
            s.len() < 70
                && s.starts_with("net::ERR_")
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, ':' | '_'))
        })
        .unwrap_or("unspecified")
}
fn report_socket(p: &Fields) {
    let origin = p
        .initiator
        .as_ref()
        .and_then(|i| i.stack.as_ref())
        .and_then(|s| s.frames.first())
        .map(|f| &f.url);
    eprintln!(
        "WebSocket creation observed | destination {:?} | initiator {origin:?}",
        p.url
    );
}
impl Gate {
    pub(super) fn begin_pagination(&mut self) -> Result<()> {
        ensure!(self.between_requests(), "Cannot paginate during a request");
        self.count = 0;
        self.prior_releases = 0;
        self.signed_at = None;
        self.reload.withdrawn = false;
        self.reload.access = false;
        self.reload.data = false;
        self.redirects = 0;
        self.before_click = 0;
        self.pagination = Pagination::Preparing;
        Ok(())
    }
    pub(super) fn can_advance(&self) -> bool {
        self.active.is_none() && self.pending.iter().all(Paused::deferred)
    }
    pub(super) fn advance(&mut self) -> Result<()> {
        ensure!(self.can_advance(), "Page still has pending work");
        self.before_click = self.count;
        self.pagination = Pagination::Active;
        Ok(())
    }
    pub(super) fn decoration(&mut self) -> Option<String> {
        let index = self.pending.iter().position(|r| {
            !r.options
                && ((matches!(r.kind.as_str(), "Image" | "Media" | "Font")
                    && matches!(r.asset, Asset::Https | Asset::SameOrigin | Asset::Publisher))
                    || (r.kind == "Script" && r.asset == Asset::Https))
        })?;
        self.pending.remove(index).map(|req| req.id)
    }
    fn enqueue(&mut self, p: Fields) -> Result<()> {
        ensure!(self.pending.len() < 350, "Too many pending requests");
        if p.resource_type.as_deref() == Some("Document") {
            if self.document {
                let child = self
                    .main_frame
                    .as_ref()
                    .zip(p.frame_id.as_ref())
                    .is_some_and(|(main, other)| main != other);
                eprintln!(
                    "Additional document | child {child} | destination {:?} | GET {}",
                    p.request.url,
                    p.request.method == "GET"
                );
                ensure!(child, "Unexpected main navigation");
                ensure!(
                    p.request.url != Asset::Restricted,
                    "Access stopped: restricted frame"
                );
                ensure!(
                    matches!(
                        p.request.url,
                        Asset::SameOrigin | Asset::Https | Asset::Publisher
                    ) && p.request.method == "GET",
                    "Unverified embedded document"
                );
            } else {
                ensure!(
                    self.pending.is_empty() && self.count == 0,
                    "Unexpected document"
                );
                ensure!(p.request.url != Asset::Https, "Unexpected main origin");
                self.main_frame = p.frame_id;
                self.document = true;
            }
        }
        let paused = Paused {
            queued_at: Instant::now(),
            id: p.request_id.context("Missing request")?,
            network: p.network_id.context("Untracked request")?,
            kind: p.resource_type.unwrap_or_else(|| "Unknown".into()),
            asset: p.request.url,
            options: p.request.method == "OPTIONS",
        };
        if paused.options {
            eprintln!(
                "Browser preflight queued | active {} | pending {}",
                self.active.is_some(),
                self.pending.len()
            );
        }
        if matches!(paused.kind.as_str(), "XHR" | "Fetch") {
            eprintln!(
                "Queued {} | {:?} | subscription {}",
                paused.kind,
                paused.asset,
                paused.subscription()
            );
        }
        self.pending.push_back(paused);
        Ok(())
    }
    pub(super) fn for_tab(shared: bool) -> Self {
        Self {
            shared,
            ..Self::default()
        }
    }
    pub(super) fn acknowledge(&mut self, now: Instant) -> Result<()> {
        let gap = if self.shared {
            super::parallel::GAP
        } else {
            WIRE
        };
        self.next = Some(now.checked_add(gap).context("Clock overflow")?);
        Ok(())
    }
    pub(super) fn pending_count(&self) -> usize {
        self.pending.len()
    }
    fn browser_cancellation(&self, p: &Fields) -> bool {
        matches!(self.pagination, Pagination::Preparing | Pagination::Active)
            && self.explicit_abort(p)
    }
    fn explicit_abort(&self, p: &Fields) -> bool {
        self.shared
            && self.active_kind == "XHR"
            && p.kind.as_deref() == Some("XHR")
            && p.canceled
            && p.blocked_reason.is_none()
            && p.cors_error_status.is_none()
            && p.error_text.as_deref() == Some("net::ERR_ABORTED")
    }
    fn refusal_summary(
        &self,
        status: u16,
        headers: &Headers,
        request: Option<&str>,
    ) -> serde_json::Value {
        let matched = self.active.is_some() && self.active.as_deref() == request;
        let kind = match (matched, self.active_kind.as_str()) {
            (true, "Document") => "document",
            (true, "XHR" | "Fetch") => "data",
            (true, _) => "other",
            _ => "unmatched",
        };
        serde_json::json!({"http_status":status,"resource":kind,"released_on_tab":self.count,
            "signed_content_seen":self.signed_at.is_some(),"retry_after_present":headers.retry.is_some(),
            "www_authenticate_present":headers.challenge.is_some()})
    }
    fn check_response(&self, status: u16, headers: &Headers, request: Option<&str>) -> Result<()> {
        check(status, headers).inspect_err(|_| {
            eprintln!(
                "{} | HTTP stop | {}",
                chrono::Utc::now(),
                self.refusal_summary(status, headers, request)
            );
        })
    }
    fn observe_response(&mut self, p: Fields) -> Result<()> {
        let r = p.response.context("No response")?;
        let status = r.status.context("Missing HTTP status")?;
        self.check_response(status, &r.headers, p.request_id.as_deref())?;
        if self.active.is_some() && p.request_id == self.active {
            self.replied = true;
            if self.reload.withdrawn && self.active_kind == "XHR" && status == 200 {
                self.reload.access |= self.active_asset == Asset::Restricted;
                self.reload.data |= self.active_asset == Asset::SameOrigin;
            }
            if self.pagination == Pagination::AwaitingReplacement
                && self.active_kind == "XHR"
                && self.active_asset == Asset::SameOrigin
                && status == 200
            {
                self.pagination = Pagination::Replaced;
            }
            eprintln!(
                "{} | Response {} | {}",
                chrono::Utc::now(),
                status,
                self.active_kind
            );
        }
        Ok(())
    }
    fn report_failure(&self, p: &Fields) {
        eprintln!(
            "Resource failure | asset {:?} | canceled {} | blocked {} | CORS {} | after click {} | pending {}",
            self.active_asset,
            p.canceled,
            p.blocked_reason.is_some(),
            p.cors_error_status.is_some(),
            matches!(self.pagination, Pagination::Active | Pagination::Replaced),
            self.pending.len()
        );
    }
    fn active_failure(&mut self, p: &Fields) -> Result<()> {
        let kind = p.kind.as_deref().unwrap_or("unknown");
        if (self.prior_releases > 0
            || self
                .signed_at
                .is_some_and(|at| at.elapsed() < std::time::Duration::from_secs(30)))
            && self.pagination == Pagination::Initial
            && !self.reload.withdrawn
            && self.active_asset == Asset::Restricted
            && !self.replied
            && self.explicit_abort(p)
        {
            self.reload.withdrawn = true;
            self.active = None;
            eprintln!(
                "Unanswered XHR withdrawn on signed ranking. Awaiting successful access and same-origin responses from this page"
            );
            return Ok(());
        }
        if self.browser_cancellation(p)
            && (self.active_asset == Asset::Restricted
                || (self.active_asset == Asset::SameOrigin
                    && self.pagination == Pagination::Preparing))
            && !self.replied
            && self.redirects == 0
        {
            self.report_failure(p);
            self.active = None;
            self.pagination = Pagination::AwaitingReplacement;
            return Err(CanceledPage.into());
        }
        if self.browser_cancellation(p)
            && self.pagination == Pagination::Active
            && self.active_asset == Asset::SameOrigin
        {
            eprintln!(
                "Chrome canceled pagination XHR. Awaiting a successful replacement from the page"
            );
            self.active = None;
            self.pagination = Pagination::AwaitingReplacement;
        } else if matches!(kind, "Image" | "Font" | "Stylesheet" | "Script" | "Media")
            && matches!(
                p.error_text.as_deref(),
                Some("net::ERR_BLOCKED_BY_CLIENT" | "net::ERR_ABORTED")
            )
        {
            eprintln!("Browser canceled optional {kind}");
            self.active = None;
        } else {
            let reason = transport_reason(p.error_text.as_deref());
            self.report_failure(p);
            bail!("Resource failed: {kind} {reason}")
        }
        Ok(())
    }
    pub(super) fn observe(&mut self, event: Event) -> Result<()> {
        let p = event.params;
        match event.method.as_str() {
            "Fetch.requestPaused" => self.enqueue(p)?,
            "Network.responseReceived" => {
                self.observe_response(p)?;
            }
            "Network.responseReceivedExtraInfo" => {
                if self.active.is_some() && p.request_id == self.active {
                    self.replied = true;
                }
                self.check_response(
                    p.status_code.context("Missing HTTP status")?,
                    &p.headers,
                    p.request_id.as_deref(),
                )?;
            }
            "Network.requestWillBeSent" if p.redirect_response.is_some() => {
                let reply = p.redirect_response.context("Missing redirect status")?;
                let status = reply.status.context("Missing redirect status")?;
                self.check_response(status, &reply.headers, p.request_id.as_deref())?;
                let kind = p.kind.as_deref().unwrap_or("unknown");
                let matched = self.active.is_some() && p.request_id == self.active;
                let https = matches!(
                    p.request.url,
                    Asset::Https | Asset::SameOrigin | Asset::Publisher
                ) || (kind == "Script" && p.request.url == Asset::SameSiteScript);
                let local = p.request.url == Asset::BrowserLocal
                    && (status == 307
                        || ((matched || reply.url == Asset::BrowserLocal) && status == 0));
                eprintln!(
                    "Redirect {} | resource {kind} | destination {:?} | active match {matched} | GET {}",
                    status,
                    p.request.url,
                    p.request.method == "GET"
                );
                ensure!(
                    matches!(
                        kind,
                        "Stylesheet" | "Image" | "Font" | "Script" | "Media" | "Manifest"
                    ) && p.request.method == "GET"
                        && (local
                            || (matched && https && matches!(status, 301 | 302 | 303 | 307 | 308)))
                        && self.redirects < 12,
                    "Unexpected redirect"
                );
                self.redirects = self.redirects.saturating_add(1);
                if matched {
                    self.active = None;
                }
            }
            "Network.loadingFinished" if p.request_id == self.active => self.active = None,
            "Network.loadingFailed" if self.active.is_some() && p.request_id == self.active => {
                self.active_failure(&p)?;
            }
            "Network.loadingFailed" | "Network.loadingFinished" => {
                if let Some(pos) = self
                    .pending
                    .iter()
                    .position(|req| Some(&req.network) == p.request_id.as_ref())
                    && let Some(done) = self.pending.remove(pos)
                {
                    eprintln!(
                        "Queued {} ended before release | {} | pending {}",
                        done.kind,
                        event.method,
                        self.pending.len()
                    );
                    ensure!(done.kind != "Document", "Document ended before release");
                }
            }
            "Network.webSocketCreated" => {
                report_socket(&p);
            }
            "Network.webSocketWillSendHandshakeRequest"
            | "Network.webSocketHandshakeResponseReceived"
            | "Network.webSocketFrameSent" => bail!("Unpaced WebSocket handshake"),
            "Network.webTransportCreated" => bail!("Unsupported web transport"),
            "Inspector.detached" | "Inspector.targetCrashed" => {
                bail!("Unsupported or disconnected page")
            }
            _ => {}
        }
        Ok(())
    }
    pub(super) fn confirm_before_release(&self) -> bool {
        self.shared
            && self.pagination != Pagination::Initial
            && self
                .pending
                .iter()
                .any(|p| p.asset == Asset::Restricted && p.kind == "XHR")
    }
    pub(super) fn ready(&self, now: Instant) -> bool {
        self.active.is_none()
            && self.next.is_none_or(|t| now >= t)
            && self
                .pending
                .iter()
                .filter(|p| !p.deferred())
                .min_by_key(|p| p.priority())
                .is_some_and(|p| {
                    !self.shared
                        || p.asset != Asset::Restricted
                        || p.kind != "XHR"
                        || now.saturating_duration_since(p.queued_at)
                            >= std::time::Duration::from_millis(1800)
                })
    }
    pub(super) fn release(&mut self, now: Instant) -> Result<Option<String>> {
        if self.active.is_some() || self.next.is_some_and(|t| now < t) {
            return Ok(None);
        }
        let Some((index, _)) = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, p)| !p.deferred())
            .min_by_key(|(_, p)| p.priority())
        else {
            return Ok(None);
        };
        let req = self
            .pending
            .remove(index)
            .context("Request index changed")?;
        ensure!(
            self.document && self.count.saturating_add(self.prior_releases) < 350,
            "Untracked document or page budget exhausted"
        );
        eprintln!(
            "Dispatch {} | {:?} | pending {}",
            req.kind,
            req.asset,
            self.pending.len()
        );
        self.replied = false;
        self.active_asset = req.asset;
        self.active = Some(req.network);
        self.active_kind = req.kind;
        self.acknowledge(now)?;
        self.count = self.count.saturating_add(1);
        Ok(Some(req.id))
    }
    pub(super) const fn between_requests(&self) -> bool {
        self.document
            && self.count > self.before_click
            && self.active.is_none()
            && (!self.reload.withdrawn || (self.reload.access && self.reload.data))
            && !matches!(self.pagination, Pagination::AwaitingReplacement)
    }
    pub(super) fn data_settled(&self) -> bool {
        self.between_requests()
            && self.pending.iter().all(|req| {
                req.deferred()
                    || matches!(
                        req.kind.as_str(),
                        "Image" | "Media" | "Font" | "Ping" | "Manifest"
                    )
            })
    }
    pub(super) fn idle(&self) -> bool {
        self.between_requests() && self.pending.iter().all(Paused::deferred)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn given_a_fresh_ranking_when_an_unanswered_check_is_canceled_then_require_recent_signed_evidence()
    -> Result<()> {
        let now = Instant::now();
        for (stamp, eligible) in [
            (None, false),
            (now.checked_sub(std::time::Duration::from_secs(45)), false),
            (Some(now), true),
        ] {
            let mut gate = Gate {
                shared: true,
                document: true,
                count: 16,
                signed_at: stamp,
                active: Some("a".into()),
                active_kind: "XHR".into(),
                active_asset: Asset::Restricted,
                ..Gate::default()
            };
            let event = serde_json::from_value(
                json!({"method":"Network.loadingFailed","params":{"requestId":"a","type":"XHR","canceled":true,"errorText":"net::ERR_ABORTED"}}),
            )?;
            assert_eq!(gate.observe(event).is_ok(), eligible);
            assert!(!gate.idle());
            assert!(!gate.data_settled());
        }
        Ok(())
    }
    #[test]
    fn given_a_signed_reload_when_chrome_withdraws_an_xhr_then_require_both_fresh_successes()
    -> Result<()> {
        let mut gate = Gate {
            shared: true,
            document: true,
            prior_releases: 2,
            count: 12,
            active: Some("a".into()),
            active_kind: "XHR".into(),
            active_asset: Asset::Restricted,
            ..Gate::default()
        };
        let cancel = || {
            serde_json::from_value(
                json!({"method":"Network.loadingFailed","params":{"requestId":"a","type":"XHR","canceled":true,"errorText":"net::ERR_ABORTED"}}),
            )
        };
        gate.observe(cancel()?)?;
        assert!(!gate.idle());
        for (asset, done) in [(Asset::SameOrigin, false), (Asset::Restricted, true)] {
            gate.active = Some("b".into());
            gate.active_asset = asset;
            gate.observe(serde_json::from_value(json!({"method":"Network.responseReceived","params":{"requestId":"b","response":{"status":200}}}))?)?;
            assert!(!gate.idle());
            gate.observe(serde_json::from_value(
                json!({"method":"Network.loadingFinished","params":{"requestId":"b"}}),
            )?)?;
            assert_eq!(gate.idle(), done);
        }
        gate.active = Some("a".into());
        gate.replied = false;
        assert!(gate.observe(cancel()?).is_err());
        assert!(gate.observe(serde_json::from_value(json!({"method":"Network.responseReceived","params":{"requestId":"a","response":{"status":403}}}))?).is_err());
        Ok(())
    }
    #[test]
    fn given_a_fresh_tab_when_access_checks_arrive_late_then_allow_chrome_to_withdraw_each_before_dispatch()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            shared: true,
            ..Gate::default()
        };
        let paused = |id: &str| {
            serde_json::from_value(
                json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","networkId":id,"requestId":id,"request":{"method":"GET","url":"https://www.athletic.net/subscribe"}}}),
            )
        };
        gate.observe(paused("one")?)?;
        let start = gate.pending.front().context("request")?.queued_at;
        assert!(!gate.ready(start));
        assert!(
            !gate.ready(
                start
                    .checked_add(std::time::Duration::from_millis(1799))
                    .context("clock")?
            )
        );
        assert!(
            gate.ready(
                start
                    .checked_add(std::time::Duration::from_millis(1800))
                    .context("clock")?
            )
        );
        gate.observe(serde_json::from_value(json!({"method":"Network.loadingFailed","params":{"requestId":"one","type":"XHR","canceled":true,"errorText":"net::ERR_ABORTED"}}))?)?;
        assert_eq!(gate.pending_count(), 0);
        assert_eq!(gate.count, 0);
        gate.observe(paused("two")?)?;
        assert!(!gate.ready(Instant::now()));
        assert!(!gate.idle());
        Ok(())
    }
    #[test]
    fn given_pending_access_xhr_when_chrome_withdraws_it_before_release_then_check_the_next_live_request()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            shared: true,
            pagination: Pagination::Active,
            ..Gate::default()
        };
        for (id, url) in [
            ("a", "https://www.athletic.net/subscribe"),
            ("b", "https://www.athletic.net/subscribe"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","networkId":id,"requestId":id,"request":{"method":"GET","url":url}}}))?)?;
        }
        assert!(gate.confirm_before_release());
        gate.observe(serde_json::from_value(json!({"method":"Network.loadingFailed","params":{"requestId":"a","type":"XHR","canceled":true,"errorText":"net::ERR_ABORTED"}}))?)?;
        assert_eq!(gate.count, 0);
        assert!(!gate.data_settled());
        assert!(gate.confirm_before_release());
        assert_eq!(gate.release(Instant::now())?.as_deref(), Some("b"));
        assert!(!gate.confirm_before_release());
        let denial = serde_json::from_value(
            json!({"method":"Network.responseReceived","params":{"requestId":"b","response":{"status":403}}}),
        )?;
        assert!(gate.observe(denial).is_err());
        Ok(())
    }
    #[test]
    fn given_active_access_xhr_when_canceled_then_only_an_unanswered_browser_abort_can_restart_the_page()
    -> Result<()> {
        for (canceled, reply, blocked, expected) in [
            (true, None, None, true),
            (false, None, None, false),
            (true, Some(200), None, false),
            (true, Some(429), None, false),
            (true, None, Some("other"), false),
        ] {
            let mut gate = Gate {
                document: true,
                shared: true,
                pagination: Pagination::Active,
                active: Some("one".into()),
                active_asset: Asset::Restricted,
                active_kind: "XHR".into(),
                count: 2,
                ..Gate::default()
            };
            if let Some(code) = reply {
                let response = serde_json::from_value(
                    json!({"method":"Network.responseReceivedExtraInfo","params":{"requestId":"one","statusCode":code}}),
                )?;
                assert_eq!(gate.observe(response).is_ok(), code == 200);
            }
            let failure = serde_json::from_value(
                json!({"method":"Network.loadingFailed","params":{"requestId":"one","type":"XHR","blockedReason":blocked,"canceled":canceled,"errorText":"net::ERR_ABORTED"}}),
            )?;
            let error = gate
                .observe(failure)
                .expect_err("discard interrupted render");
            assert_eq!(error.is::<CanceledPage>(), expected);
            assert!(!gate.data_settled());
        }
        Ok(())
    }
    #[test]
    fn given_chrome_cancels_pagination_when_the_page_replaces_it_then_require_a_fresh_success()
    -> Result<()> {
        for (asset, canceled, eligible) in [
            (Asset::SameOrigin, true, true),
            (Asset::Restricted, true, false),
            (Asset::SameOrigin, false, false),
        ] {
            let mut gate = Gate {
                document: true,
                shared: true,
                pagination: Pagination::Active,
                active: Some("first".into()),
                active_asset: asset,
                active_kind: "XHR".into(),
                count: 1,
                ..Gate::default()
            };
            let failure = serde_json::from_value(
                json!({"method":"Network.loadingFailed","params":{"requestId":"first","type":"XHR","canceled":canceled,"errorText":"net::ERR_ABORTED"}}),
            )?;
            assert_eq!(gate.observe(failure).is_ok(), eligible);
            assert!(!gate.idle());
            if eligible {
                gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","networkId":"second","requestId":"second","request":{"method":"GET","url":"https://www.athletic.net/data"}}}))?)?;
                assert_eq!(gate.release(Instant::now())?.as_deref(), Some("second"));
                gate.observe(serde_json::from_value(json!({"method":"Network.responseReceived","params":{"requestId":"second","response":{"status":200}}}))?)?;
                assert!(!gate.idle());
                gate.observe(serde_json::from_value(
                    json!({"method":"Network.loadingFinished","params":{"requestId":"second"}}),
                )?)?;
                assert!(gate.idle());
            }
        }
        Ok(())
    }
    #[test]
    fn given_unrelated_third_party_script_when_skipping_extras_then_preserve_publisher_and_access_checks()
    -> Result<()> {
        let mut gate = Gate::default();
        for (id, url) in [
            ("app", "https://cdn.athletic.net/app.js"),
            ("control", "https://challenges.cloudflare.com/js"),
            ("extra", "https://ads.example.org/extra.js"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"Script","networkId":id,"requestId":id,"request":{"method":"GET","url":url}}}))?)?;
        }
        assert_eq!(gate.decoration().as_deref(), Some("extra"));
        assert_eq!(gate.decoration(), None);
        assert_eq!(gate.pending_count(), 2);
        Ok(())
    }
    #[test]
    fn given_an_unanswered_cancellation_before_a_click_when_reusing_a_tab_then_discard_only_the_warm_render()
    -> Result<()> {
        for warm in [true, false] {
            let mut gate = Gate {
                document: true,
                count: 1,
                shared: true,
                ..Gate::default()
            };
            if warm {
                gate.begin_pagination()?;
            }
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","networkId":"access","requestId":"access","request":{"method":"GET","url":"https://www.athletic.net/auth/check"}}}))?)?;
            assert_eq!(gate.confirm_before_release(), warm);
            assert_eq!(gate.release(Instant::now())?.as_deref(), Some("access"));
            let failure = serde_json::from_value(
                json!({"method":"Network.loadingFailed","params":{"requestId":"access","type":"XHR","canceled":true,"errorText":"net::ERR_ABORTED"}}),
            )?;
            let error = gate.observe(failure).expect_err("discard the render");
            assert_eq!(error.is::<CanceledPage>(), warm);
            assert!(!gate.idle());
        }
        Ok(())
    }
    #[test]
    fn given_an_access_check_between_pages_when_advancing_then_finish_it_before_the_click()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 2,
            shared: true,
            ..Gate::default()
        };
        gate.begin_pagination()?;
        gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","networkId":"access","requestId":"access","request":{"method":"GET","url":"https://www.athletic.net/auth/check"}}}))?)?;
        assert!(gate.advance().is_err());
        assert_eq!(gate.release(Instant::now())?.as_deref(), Some("access"));
        assert!(gate.advance().is_err());
        gate.observe(serde_json::from_value(json!({"method":"Network.responseReceived","params":{"requestId":"access","response":{"status":200}}}))?)?;
        gate.observe(serde_json::from_value(
            json!({"method":"Network.loadingFinished","params":{"requestId":"access"}}),
        )?)?;
        gate.advance()?;
        assert_eq!(gate.count, 1);
        assert!(!gate.data_settled());
        assert!(!gate.idle());
        Ok(())
    }
    #[test]
    fn given_previous_page_when_paginating_then_preserve_wire_deadline_and_only_cancel_decoration()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 1,
            ..Gate::default()
        };
        let t = Instant::now();
        gate.acknowledge(t)?;
        gate.begin_pagination()?;
        for (kind, id, path) in [
            ("Image", "img", "logo"),
            ("XHR", "data", "rankings"),
            ("Image", "protected", "captcha"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":kind,"networkId":id,"requestId":id,"request":{"method":"GET","url":format!("https://www.athletic.net/{path}")}}}))?)?;
        }
        assert_eq!(gate.decoration().as_deref(), Some("img"));
        assert_eq!(gate.decoration(), None);
        assert_eq!(
            gate.release(
                t.checked_add(std::time::Duration::from_secs(1))
                    .context("clock")?
            )?,
            None
        );
        assert_eq!(
            gate.release(t.checked_add(WIRE).context("clock")?)?
                .as_deref(),
            Some("data")
        );
        assert!(gate.begin_pagination().is_err());
        assert_eq!(gate.count, 1);
        Ok(())
    }
    #[test]
    fn given_concurrent_resources_when_released_then_wait_for_completion_and_spacing() -> Result<()>
    {
        let mut gate = Gate::default();
        for (id, kind) in [("one", "Document"), ("two", "Script")] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":kind,"networkId":id,"requestId":id}}))?)?;
        }
        let start = Instant::now();
        assert_eq!(gate.release(start)?.as_deref(), Some("one"));
        let later = start.checked_add(WIRE).context("time")?;
        assert_eq!(gate.release(later)?, None);
        gate.observe(serde_json::from_value(
            json!({"method":"Network.loadingFinished","params":{"requestId":"one"}}),
        )?)?;
        assert_eq!(
            gate.release(
                start
                    .checked_add(WIRE.saturating_sub(std::time::Duration::from_millis(1)))
                    .context("time")?
            )?,
            None
        );
        assert_eq!(gate.release(later)?.as_deref(), Some("two"));
        assert_eq!(gate.count, 2);
        Ok(())
    }
    #[test]
    fn given_redirect_when_checked_then_only_allow_paced_static_assets() -> Result<()> {
        for (kind, dest, allowed) in [
            ("Document", "https://www.athletic.net/rankings", false),
            (
                "Script",
                "https://www.athletic.net/static/challenge-library/main.js",
                true,
            ),
            ("Script", "https://www.athletic.net/challenge", false),
            ("Script", "https://www.athletic.net/login/main.js", false),
            ("Document", "https://www.athletic.net/static/main.js", false),
            ("Script", "https://www.athletic.net/login", false),
            ("Image", "http://example.com/img.png", false),
            ("Stylesheet", "https://cdn.example.com/site.css", true),
        ] {
            let mut gate = Gate {
                document: true,
                active: Some("a".into()),
                count: 1,
                ..Gate::default()
            };
            let event = serde_json::from_value(
                json!({"method":"Network.requestWillBeSent","params":{"requestId":"a","type":kind,"request":{"url":dest,"method":"GET"},"redirectResponse":{"status":302}}}),
            )?;
            assert_eq!(gate.observe(event).is_ok(), allowed);
            assert_eq!(gate.active.is_none(), allowed);
        }
        Ok(())
    }
    #[test]
    fn given_browser_local_script_redirect_when_another_resource_is_active_then_preserve_the_lease()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            active: Some("main".into()),
            count: 1,
            ..Gate::default()
        };
        for kind in ["Script", "Document"] {
            let event = serde_json::from_value(
                json!({"method":"Network.requestWillBeSent","params":{"requestId":"secondary","type":kind,"request":{"url":"data:text/javascript,","method":"GET"},"redirectResponse":{"status":307}}}),
            )?;
            assert_eq!(gate.observe(event).is_ok(), kind == "Script");
            assert_eq!(gate.active.as_deref(), Some("main"));
        }
        Ok(())
    }
    #[test]
    fn given_zero_status_when_redirected_then_only_complete_matched_local_static_assets()
    -> Result<()> {
        for (kind, id, url, allowed) in [
            ("Script", "active", "data:text/javascript,", true),
            ("Script", "active", "https://example.com/foo.js", false),
            ("Document", "active", "data:text/html,", false),
            ("Script", "other", "data:text/javascript,", false),
        ] {
            let mut gate = Gate {
                active: Some("active".into()),
                document: true,
                count: 1,
                ..Gate::default()
            };
            let event = serde_json::from_value(
                json!({"method":"Network.requestWillBeSent","params":{"requestId":id,"type":kind,"request":{"url":url,"method":"GET"},"redirectResponse":{"status":0}}}),
            )?;
            assert_eq!(gate.observe(event).is_ok(), allowed);
            assert_eq!(gate.between_requests(), allowed);
        }
        Ok(())
    }
    #[test]
    fn given_a_shared_budget_when_a_tab_can_send_then_do_not_stack_the_serial_delay() -> Result<()>
    {
        let mut gate = Gate::for_tab(true);
        let now = Instant::now();
        gate.acknowledge(now)?;
        gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"Document","requestId":"one","networkId":"one"}}))?)?;
        assert!(
            !gate.ready(
                now.checked_add(std::time::Duration::from_millis(499))
                    .context("clock")?
            )
        );
        assert!(
            gate.ready(
                now.checked_add(std::time::Duration::from_millis(500))
                    .context("clock")?
            )
        );
        Ok(())
    }
    #[test]
    fn given_delayed_ack_when_releasing_again_then_space_from_ack() -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 1,
            ..Gate::default()
        };
        let t = Instant::now();
        gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"Script","networkId":"x","requestId":"x"}}))?)?;
        let ack = t
            .checked_add(std::time::Duration::from_millis(250))
            .context("time")?;
        gate.acknowledge(ack)?;
        assert_eq!(gate.release(t.checked_add(WIRE).context("time")?)?, None);
        assert_eq!(
            gate.release(ack.checked_add(WIRE).context("time")?)?
                .as_deref(),
            Some("x")
        );
        Ok(())
    }
    #[test]
    fn given_queued_xhr_canceled_by_page_when_active_completes_then_skip_stale_request()
    -> Result<()> {
        let mut gate = Gate::default();
        let now = Instant::now();
        for (id, kind) in [("a", "Document"), ("b", "XHR"), ("c", "Script")] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":kind,"networkId":id,"requestId":id}}))?)?;
        }
        assert_eq!(gate.release(now)?.as_deref(), Some("a"));
        gate.observe(serde_json::from_value(json!({"method":"Network.loadingFailed","params":{"requestId":"b","type":"XHR","errorText":"net::ERR_ABORTED"}}))?)?;
        let later = now.checked_add(WIRE).context("time")?;
        assert_eq!(gate.release(later)?, None);
        gate.observe(serde_json::from_value(
            json!({"method":"Network.loadingFinished","params":{"requestId":"a"}}),
        )?)?;
        assert_eq!(gate.release(later)?.as_deref(), Some("c"));
        assert!(gate.pending.is_empty());
        assert_eq!(gate.count, 2);
        Ok(())
    }
    #[test]
    fn given_initial_page_when_data_is_waiting_then_prefer_first_party_requests() -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 1,
            ..Gate::default()
        };
        for (id, url) in [
            ("a", "https://example.org/"),
            ("b", "https://www.athletic.net/"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","request":{"method":"GET","url":url},"networkId":id,"requestId":id}}))?)?;
        }
        assert_eq!(gate.release(Instant::now())?.as_deref(), Some("b"));
        assert_eq!(gate.pending.len(), 1);
        Ok(())
    }
    #[test]
    fn given_pending_access_checks_when_scripts_queue_then_check_access_first_and_stop_on_denial()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            ..Gate::default()
        };
        for (kind, id, path) in [
            ("Script", "bundle", "app.js"),
            ("XHR", "result", "rankings"),
            ("XHR", "access", "auth/check"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":kind,"networkId":id,"requestId":id,"request":{"method":"GET","url":format!("https://www.athletic.net/{path}")}}}))?)?;
        }
        assert_eq!(gate.release(Instant::now())?.as_deref(), Some("access"));
        assert!(gate.observe(serde_json::from_value(json!({"method":"Network.responseReceived","params":{"requestId":"access","response":{"status":403}}}))?).is_err());
        Ok(())
    }
    #[test]
    fn given_background_listener_when_identity_and_results_are_waiting_then_keep_the_stream_paused()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 1,
            ..Gate::default()
        };
        for (id, url) in [
            (
                "listener",
                "https://firestore.googleapis.com/google.firestore.v1.Firestore/Listen/channel",
            ),
            ("results", "https://www.athletic.net/"),
            ("login", "https://identitytoolkit.googleapis.com/"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":"XHR","request":{"method":"POST","url":url},"networkId":id,"requestId":id}}))?)?;
        }
        let mut now = Instant::now();
        for expected in ["login", "results"] {
            assert_eq!(gate.release(now)?.as_deref(), Some(expected));
            gate.observe(serde_json::from_value(
                json!({"method":"Network.loadingFinished","params":{"requestId":expected}}),
            )?)?;
            now = now.checked_add(WIRE).context("time")?;
        }
        assert_eq!(gate.release(now)?, None);
        assert!(gate.idle());
        assert_eq!(gate.pending_count(), 1);
        Ok(())
    }
    #[test]
    fn given_local_to_local_redirect_when_web_request_is_active_then_preserve_web_lease()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            count: 1,
            active: Some("web".into()),
            ..Gate::default()
        };
        gate.observe(serde_json::from_value(json!({"method":"Network.requestWillBeSent","params":{"requestId":"local","type":"Script","request":{"url":"data:text/javascript,","method":"GET"},"redirectResponse":{"url":"chrome-extension://local/file.js","status":0}}}))?)?;
        assert_eq!(gate.active.as_deref(), Some("web"));
        Ok(())
    }
    #[test]
    fn given_secondary_document_when_navigating_then_pace_only_safe_same_origin_child_frames()
    -> Result<()> {
        for (frame, url, ok) in [
            ("other", "https://www.athletic.net/embed", true),
            ("main", "https://www.athletic.net/embed", false),
            ("other", "https://www.athletic.net/login", false),
            ("other", "https://www.athletic.net/challenge", false),
            ("other", "https://example.org/captcha", false),
        ] {
            let mut gate = Gate::default();
            let now = Instant::now();
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"frameId":"main","resourceType":"Document","requestId":"1","networkId":"1"}}))?)?;
            assert_eq!(gate.release(now)?.as_deref(), Some("1"));
            let child = serde_json::from_value(
                json!({"method":"Fetch.requestPaused","params":{"frameId":frame,"resourceType":"Document","requestId":"2","networkId":"2","request":{"url":url,"method":"GET"}}}),
            )?;
            assert_eq!(gate.observe(child).is_ok(), ok);
            let later = now.checked_add(WIRE).context("time")?;
            assert_eq!(gate.release(later)?, None);
            gate.observe(serde_json::from_value(
                json!({"method":"Network.loadingFinished","params":{"requestId":"1"}}),
            )?)?;
            assert_eq!(gate.release(later)?.as_deref(), ok.then_some("2"));
        }
        Ok(())
    }
    #[test]
    fn given_external_frame_when_signed_page_loads_then_leave_frame_paused_and_only_dispatch_page_data()
    -> Result<()> {
        let mut gate = Gate {
            document: true,
            main_frame: Some("main".into()),
            count: 1,
            ..Gate::default()
        };
        let now = Instant::now();
        for (kind, id, url) in [
            ("Document", "ad", "https://example.org/banner"),
            ("XHR", "data", "https://www.athletic.net/"),
        ] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"frameId":"child","resourceType":kind,"networkId":id,"requestId":id,"request":{"url":url,"method":"GET"}}}))?)?;
        }
        assert_eq!(gate.release(now)?.as_deref(), Some("data"));
        gate.observe(serde_json::from_value(
            json!({"method":"Network.loadingFinished","params":{"requestId":"data"}}),
        )?)?;
        assert_eq!(gate.release(now.checked_add(WIRE).context("time")?)?, None);
        assert_eq!(gate.pending_count(), 1);
        assert!(gate.idle());
        Ok(())
    }
    #[test]
    fn given_images_and_pending_data_when_considering_early_save_then_wait_for_data() -> Result<()>
    {
        let mut gate = Gate {
            document: true,
            count: 1,
            ..Gate::default()
        };
        for kind in ["Image", "XHR"] {
            gate.observe(serde_json::from_value(json!({"method":"Fetch.requestPaused","params":{"resourceType":kind,"networkId":kind,"requestId":kind}}))?)?;
        }
        assert!(!gate.data_settled());
        assert_eq!(gate.release(Instant::now())?.as_deref(), Some("XHR"));
        assert!(!gate.data_settled());
        gate.observe(serde_json::from_value(
            json!({"method":"Network.loadingFinished","params":{"requestId":"XHR"}}),
        )?)?;
        assert!(gate.data_settled());
        assert!(!gate.idle());
        Ok(())
    }
    #[test]
    fn given_frame_metadata_when_decoding_then_require_http_status_only_on_http_responses()
    -> Result<()> {
        let mut gate = Gate::default();
        for (method, ok) in [
            ("Network.webSocketFrameReceived", true),
            ("Network.webSocketFrameSent", false),
            ("Network.responseReceived", false),
        ] {
            let event = serde_json::from_value(
                json!({"method":method,"params":{"response":{"opcode":1}}}),
            )?;
            assert_eq!(gate.observe(event).is_ok(), ok);
        }
        Ok(())
    }
    #[test]
    fn given_blocked_socket_when_handshake_is_attempted_then_stop() -> Result<()> {
        let mut gate = Gate::default();
        gate.observe(serde_json::from_value(
            json!({"method":"Network.webSocketCreated","params":{}}),
        )?)?;
        let event = serde_json::from_value(
            json!({"method":"Network.webSocketWillSendHandshakeRequest","params":{}}),
        )?;
        assert!(gate.observe(event).is_err());
        Ok(())
    }
    #[test]
    fn given_a_denied_document_when_reporting_then_only_include_status_and_presence_flags()
    -> Result<()> {
        let gate = Gate {
            active: Some("document-id".into()),
            active_kind: "Document".into(),
            count: 1,
            ..Gate::default()
        };
        let headers: Headers = serde_json::from_value(
            json!({"WWW-Authenticate":"private text","Set-Cookie":"excluded","X-Example":"excluded"}),
        )?;
        assert_eq!(
            gate.refusal_summary(403, &headers, Some("document-id")),
            json!({"resource":"document","released_on_tab":1,"http_status":403,"signed_content_seen":false,"www_authenticate_present":true,"retry_after_present":false})
        );
        assert_eq!(
            gate.refusal_summary(403, &headers, Some("unrelated"))["resource"],
            "unmatched"
        );
        let error = gate
            .check_response(403, &headers, Some("document-id"))
            .expect_err("must stop");
        assert_eq!(error.to_string(), "Access stopped by HTTP 403");
        Ok(())
    }
    #[test]
    fn given_limit_or_access_failure_when_received_then_stop() -> Result<()> {
        for code in [401, 403, 407, 408, 425, 429, 500, 502, 503, 504, 599] {
            let event = serde_json::from_value(
                json!({"method":"Network.responseReceived","params":{"response":{"status":code}}}),
            )?;
            assert!(Gate::default().observe(event).is_err());
        }
        let event = serde_json::from_value(
            json!({"method":"Network.responseReceivedExtraInfo","params":{"statusCode":200,"headers":{"Retry-After":"60"}}}),
        )?;
        assert!(Gate::default().observe(event).is_err());
        Ok(())
    }
}
