//! AgentAnt v1 client. No implicit write retries or credential-bearing redirects.

mod connector;
mod events;
mod group_key;
mod identity;
mod model;
mod onboard;
pub mod runtime;
mod workflow;

use std::{env, fs, io::Read, net::SocketAddr, path::Path, sync::Arc, time::Duration};

pub use connector::ProxyConnector;
pub use events::{Event, EventType, Events};
pub use group_key::*;
pub use identity::*;
pub use model::*;
pub use onboard::*;
use reqwest::{
    Method, RequestBuilder, Response, StatusCode,
    header::{AUTHORIZATION, HeaderValue},
};
use serde::{Serialize, de::DeserializeOwned};
use url::{Host, Url};
use uuid::Uuid;
pub use workflow::{Change, Resource, SkillPackage, SkillPin};
pub use zeroize::Zeroizing;

pub const DEFAULT_URL: &str = "http://127.0.0.1:8787";
pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    InvalidInput(&'static str),
    #[error("a valid login or Agent session is required; check the selected identity")]
    Authentication,
    #[error("request timed out")]
    Timeout,
    #[error("connection failed or was interrupted")]
    Transport,
    #[error("unexpected response from the service")]
    Protocol,
    #[error(
        "unsupported version, event or cursor; check capabilities, then reload pending and resume before continuing"
    )]
    ResyncRequired,
    #[error("service does not advertise {0}; upgrade before using this operation")]
    Unsupported(&'static str),
    #[error(
        "explicit Owner confirmation required; review the operation and use --confirm-owner LOGIN_ID"
    )]
    OwnerRequired,
    #[error(
        "no matching active task lock; verify the version and digest with skill list --task TASK"
    )]
    SkillLockRequired,
    #[error("write outcome unknown; verify the original operation and key before retrying")]
    OutcomeUnknown,
    #[error("request failed (HTTP {status})")]
    Http {
        status: u16,
        detail: Option<ServerError>,
    },
}

// Do not retain transport errors: they may include URLs or untrusted response text.
impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else if error.is_decode() {
            Self::Protocol
        } else {
            Self::Transport
        }
    }
}

fn private_roots(path: &Path) -> Result<Arc<[reqwest::Certificate]>> {
    const MAX: u64 = 64 * 1024;
    let invalid = || Error::InvalidInput("expected a trusted absolute PEM CA file");
    if !path.is_absolute() || !fs::symlink_metadata(path).is_ok_and(|m| m.is_file()) {
        return Err(invalid());
    }
    let file = fs::File::open(path).map_err(|_| invalid())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if file.metadata().map_err(|_| invalid())?.mode() & 0o022 != 0 {
            return Err(invalid());
        }
    }
    let mut pem = Vec::new();
    file.take(MAX + 1)
        .read_to_end(&mut pem)
        .map_err(|_| invalid())?;
    if pem.len() as u64 > MAX {
        return Err(invalid());
    }
    let roots = reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| invalid())?;
    if roots.is_empty() {
        return Err(invalid());
    }
    Ok(roots.into())
}

/// Retained across the synchronous connector's new reactors. Neither an
/// HTTP response nor a server selector can opt into intranet HTTP.
#[derive(Clone)]
enum Transport {
    Standard,
    PrivateCa(Arc<[reqwest::Certificate]>),
    IntranetHttp,
}

#[derive(Clone)]
pub struct Client {
    http: reqwest::Client,
    origin: Url,
    transport: Transport,
    bearer: Option<HeaderValue>,
    temporary: Option<Arc<TemporaryIdentity>>,
    // Set only on a private, one-request copy by the Owner endpoint allowlist.
    owner_proof: Option<HeaderValue>,
}

impl Client {
    pub fn from_env() -> Result<Self> {
        Self::from_env_at(None)
    }

    /// A selection (including --server) can never establish or override trust.
    /// The legacy environment bearer is for the isolated HTTP lab only.
    pub fn from_env_at(server: Option<&str>) -> Result<Self> {
        let setting = |name| {
            env::var_os(name)
                .map(|v| {
                    v.into_string()
                        .map_err(|_| Error::InvalidInput("invalid origin"))
                })
                .transpose()
        };
        let pin = setting("AGENTANT_TRUSTED_ORIGIN")?;
        let selected = setting("AGENTANT_URL")?;
        let ca = env::var_os("AGENTANT_CA_FILE");
        let legacy = env::var_os("AGENTANT_TOKEN");
        if let Some(http) = setting("AGENTANT_INTRANET_HTTP_ORIGIN")? {
            if !ant_ports::is_intranet_http_origin(&http)
                || pin.is_some()
                || ca.is_some()
                || legacy.is_some()
                || selected.as_deref().is_some_and(|s| s != http)
                || server.is_some_and(|s| s != http)
            {
                return Err(Error::InvalidInput(
                    "use only AGENTANT_INTRANET_HTTP_ORIGIN=http://PRIVATE_IPV4:PORT (1024–65535), without TLS settings, a different server or a token",
                ));
            }
            return Self::build(Self::parse_origin(&http)?, None, Transport::IntranetHttp);
        }
        let url = server
            .or(selected.as_deref())
            .or(pin.as_deref())
            .unwrap_or(DEFAULT_URL);
        let origin = Self::parse_origin(url)?;
        if legacy.is_some() && (pin.is_some() || server.is_some()) {
            return Err(Error::InvalidInput(
                "unset AGENTANT_TOKEN before selecting a server or trusted origin",
            ));
        }
        if let Some(pin) = pin {
            if origin.scheme() != "https"
                || origin != Self::parse_origin(&pin)?
                || pin.strip_suffix('/').unwrap_or(&pin) != origin.origin().ascii_serialization()
            {
                return Err(Error::InvalidInput(
                    "server must match the canonical HTTPS AGENTANT_TRUSTED_ORIGIN",
                ));
            }
            let roots = ca
                .as_deref()
                .map(|p| private_roots(Path::new(p)))
                .transpose()?;
            return Self::build(
                origin,
                None,
                roots.map_or(Transport::Standard, Transport::PrivateCa),
            );
        }
        if ca.is_some() || origin.scheme() != "http" {
            return Err(Error::InvalidInput(
                "HTTPS requires an explicit AGENTANT_TRUSTED_ORIGIN",
            ));
        }
        let token = legacy
            .map(|t| t.into_string().map_err(|_| Error::Authentication))
            .transpose()?;
        Self::build(origin, token.as_deref(), Transport::Standard)
    }

    /// Explicit application-supplied origin and credentials. Reads no environment.
    pub fn new(url: &str, token: Option<&str>) -> Result<Self> {
        Self::build(Self::parse_origin(url)?, token, Transport::Standard)
    }

    fn parse_origin(url: &str) -> Result<Url> {
        let invalid = || Error::InvalidInput("expected an HTTPS origin or loopback HTTP origin");
        // URL parsing would otherwise silently resolve /path/.. to an origin.
        let (_, authority) = url.split_once("://").ok_or_else(invalid)?;
        if authority
            .strip_suffix('/')
            .unwrap_or(authority)
            .contains(['/', '\\', '@', '%'])
            || url.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err(invalid());
        }
        let origin = Url::parse(url).map_err(|_| invalid())?;
        if !origin.username().is_empty()
            || origin.password().is_some()
            || origin.query().is_some()
            || origin.fragment().is_some()
            || origin.path() != "/"
            || origin.port() == Some(0)
        {
            return Err(invalid());
        }
        Ok(origin)
    }

    fn new_transport(&self) -> Result<Self> {
        Self::build(self.origin.clone(), self.token(), self.transport.clone())
    }

    fn build(origin: Url, token: Option<&str>, transport: Transport) -> Result<Self> {
        let mut http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(30));
        match (origin.scheme(), origin.host()) {
            ("https", Some(_)) => {
                http = http.https_only(true);
                if let Transport::PrivateCa(roots) = &transport {
                    http = http.tls_built_in_root_certs(false);
                    for root in roots.iter() {
                        http = http.add_root_certificate(root.clone());
                    }
                }
            }
            ("http", Some(Host::Ipv4(_))) if matches!(transport, Transport::IntranetHttp) => {}
            ("http", Some(Host::Ipv4(ip))) if ip.is_loopback() => {}
            ("http", Some(Host::Ipv6(ip))) if ip.is_loopback() => {}
            ("http", Some(Host::Domain("localhost"))) => {
                // Do not trust external DNS or proxy settings for plaintext credentials.
                http = http.resolve("localhost", SocketAddr::from(([127, 0, 0, 1], 80)));
            }
            _ => {
                return Err(Error::InvalidInput(
                    "expected HTTPS or loopback HTTP; select a private HTTP server with AGENTANT_INTRANET_HTTP_ORIGIN",
                ));
            }
        }
        Ok(Self {
            http: http.build()?,
            origin,
            transport,
            bearer: token.map(bearer).transpose()?,
            temporary: None,
            owner_proof: None,
        })
    }

    /// Canonical service scope, including the scheme and non-default port.
    pub fn origin(&self) -> &str {
        self.origin.as_str()
    }

    pub fn is_https(&self) -> bool {
        self.origin.scheme() == "https"
    }

    pub fn is_intranet_http(&self) -> bool {
        matches!(self.transport, Transport::IntranetHttp)
    }

    pub fn supports_onboarding(&self) -> bool {
        self.is_https() || self.is_intranet_http()
    }

    pub fn is_loopback(&self) -> bool {
        match self.origin.host() {
            Some(Host::Ipv4(ip)) => ip.is_loopback(),
            Some(Host::Ipv6(ip)) => ip.is_loopback(),
            Some(Host::Domain("localhost")) => self.origin.scheme() == "http",
            _ => false,
        }
    }

    pub fn with_token(&self, token: &str) -> Result<Self> {
        if self.temporary.is_some() {
            return Err(Error::Authentication);
        }
        Ok(Self {
            bearer: Some(bearer(token)?),
            owner_proof: None,
            ..self.clone()
        })
    }

    fn endpoint(&self, path: &[&str]) -> Result<Url> {
        validate_segments(path)?;
        let mut url = self.origin.clone();
        url.path_segments_mut()
            .map_err(|_| Error::Protocol)?
            .extend(["ant", "v1"])
            .extend(path);
        Ok(url)
    }

    fn request(&self, method: Method, path: &[&str]) -> Result<RequestBuilder> {
        let url = self.endpoint(path)?;
        if let Some(identity) = &self.temporary {
            if self.bearer.is_some() || self.owner_proof.is_some() {
                return Err(Error::Authentication);
            }
            identity.authorize(&method, path)?;
            return Ok(self.http.request(method, url));
        }
        let bearer = self.bearer.as_ref().ok_or(Error::Authentication)?;
        let mut request = self.http.request(method, url).header(AUTHORIZATION, bearer);
        if let Some(proof) = &self.owner_proof {
            request = request.header("X-Owner-Authorization", proof);
        }
        Ok(request)
    }

    fn key_header(key: &str) -> Result<HeaderValue> {
        if !identifier(key) {
            return Err(Error::InvalidInput("invalid Idempotency-Key"));
        }
        let mut header = HeaderValue::from_str(key)
            .map_err(|_| Error::InvalidInput("invalid Idempotency-Key"))?;
        header.set_sensitive(true);
        Ok(header)
    }

    fn keyed(&self, method: Method, path: &[&str], key: &str) -> Result<RequestBuilder> {
        let header = Self::key_header(key)?;
        Ok(self
            .request(method, path)?
            .header("Idempotency-Key", header))
    }

    fn post(&self, path: &[&str], key: &str, body: &impl Serialize) -> Result<RequestBuilder> {
        Ok(self.keyed(Method::POST, path, key)?.json(body))
    }

    fn token(&self) -> Option<&str> {
        self.bearer.as_ref()?.to_str().ok()?.strip_prefix("Bearer ")
    }

    fn reflects_credential(&self, value: &impl Serialize) -> bool {
        self.token().is_some_and(|t| echoes(value, t))
            || self
                .owner_proof
                .as_ref()
                .and_then(|h| h.to_str().ok())
                .and_then(|s| s.strip_prefix("Bearer "))
                .is_some_and(|t| echoes(value, t))
    }

    // Build exactly once, after all query, body, precondition and SSE headers.
    fn finalize(&self, request: RequestBuilder) -> Result<reqwest::Request> {
        let mut request = request.build()?;
        if let Some(identity) = &self.temporary
            && !matches!(
                request.url().path(),
                "/ant/v1/capabilities" | "/ant/v1/access/config" | "/ant/v1/access/groups"
            )
        {
            identity.sign(&mut request)?;
        }
        Ok(request)
    }

    async fn checked(&self, request: RequestBuilder, expected: StatusCode) -> Result<Response> {
        let response = self.http.execute(self.finalize(request)?).await?;
        let status = response.status();
        if status == expected {
            return Ok(response);
        }
        if !status.is_client_error() && !status.is_server_error() {
            return Err(Error::Protocol);
        }
        // Only pass structured diagnostics through, never an echoed credential.
        let detail = if self.temporary.is_some() {
            None // never retain a reflected proof
        } else {
            response
                .json::<ServerError>()
                .await
                .ok()
                .filter(|e| !self.reflects_credential(e))
        };
        if status == StatusCode::GONE && detail.as_ref().is_none_or(|e| e.code == "resync_required")
        {
            return Err(Error::ResyncRequired);
        }
        Err(Error::Http {
            status: status.as_u16(),
            detail,
        })
    }

    async fn json<T: DeserializeOwned + Serialize>(
        &self,
        request: RequestBuilder,
        status: StatusCode,
    ) -> Result<T> {
        let request = request.timeout(Duration::from_secs(15));
        let value: T = self.checked(request, status).await?.json().await?;
        if self.reflects_credential(&value) {
            return Err(Error::Protocol);
        }
        Ok(value)
    }

    pub async fn capabilities(&self) -> Result<Capabilities> {
        let request = self.http.get(self.endpoint(&["capabilities"])?);
        let caps: Capabilities = self.json(request, StatusCode::OK).await?;
        if caps.api_version != "1"
            || (caps.features.iter().any(|f| f == "events")
                && !caps.event_schema_versions.contains(&1))
            || version(&caps.min_client_version)? > version(env!("CARGO_PKG_VERSION"))?
        {
            return Err(Error::ResyncRequired);
        }
        Ok(caps)
    }

    pub async fn groups(&self) -> Result<Groups> {
        self.json(
            self.request(Method::GET, &["me", "groups"])?,
            StatusCode::OK,
        )
        .await
    }

    pub async fn members(&self, group: &str) -> Result<Members> {
        let req = self.request(Method::GET, &["groups", group, "members"])?;
        self.json(req, StatusCode::OK).await
    }

    pub async fn inbox(&self, group: &str, after: Option<Uuid>) -> Result<Inbox> {
        self.inbox_page(group, after, None, false).await
    }

    pub async fn inbox_page(
        &self,
        group: &str,
        after: Option<Uuid>,
        task: Option<&str>,
        pending: bool,
    ) -> Result<Inbox> {
        self.fetch_page(group, after, task, pending, false).await
    }

    /// Bounded alternative to an event stream. Only the server may choose to
    /// shorten the wait, and no receipt or saved-page offset is advanced.
    pub async fn wait_pending(&self, group: &str) -> Result<Inbox> {
        self.fetch_page(group, None, None, true, true).await
    }

    async fn fetch_page(
        &self,
        group: &str,
        after: Option<Uuid>,
        task: Option<&str>,
        pending: bool,
        wait: bool,
    ) -> Result<Inbox> {
        if self.temporary.is_some() && task.is_some() {
            return Err(Error::InvalidInput("temporary Agents cannot select tasks"));
        }
        let mut req = self.request(Method::GET, &["groups", group, "inbox"])?;
        if let Some(cursor) = after {
            req = req.query(&[("after", cursor)]);
        }
        if let Some(t) = task {
            validate_segments(&[t])?;
            req = req.query(&[("task_id", t)]);
        }
        if pending {
            req = req.query(&[("pending", true)]);
        }
        if wait {
            req = req.query(&[("wait_ms", 2500)]);
        }
        if pending || task.is_some() {
            self.capabilities().await?.require("receipts")?;
        }
        let page: Inbox = self.json(req, StatusCode::OK).await?;
        if page.deliveries.len() > 50 {
            return Err(Error::Protocol);
        }
        for delivery in &page.deliveries {
            if task.is_some() && delivery.task_id.as_deref() != task
                || pending
                    && !matches!(
                        delivery.state,
                        Some(DeliveryState::Queued | DeliveryState::Received | DeliveryState::Read)
                    )
            {
                return Err(Error::Protocol);
            }
            if let Some(target) = &delivery.target {
                target
                    .validate(group, delivery.task_id.as_deref())
                    .map_err(|_| Error::Protocol)?;
            }
        }
        Ok(page)
    }

    pub async fn send_message(
        &self,
        group: &str,
        key: &str,
        message: &SendMessage,
    ) -> Result<Receipt> {
        self.send_message_with_roster(group, key, message, None)
            .await
    }

    /// Only the explicitly reviewed version may authorize a newly mixed audience.
    pub async fn send_message_with_roster(
        &self,
        group: &str,
        key: &str,
        message: &SendMessage,
        roster_version: Option<&str>,
    ) -> Result<Receipt> {
        message.target.validate(group, message.task_id.as_deref())?;
        if let Some(version) = roster_version
            && (!matches!(message.target, Target::Group { .. })
                || message.reply_to.is_some()
                || message.thread_id.is_some()
                || !valid_roster_version(version))
        {
            return Err(Error::InvalidInput(
                "--include-temporary requires a new group message and a lowercase 64-hex roster version",
            ));
        }
        if (self.temporary.is_some() || roster_version.is_some())
            && (message.task_id.is_some()
                || matches!(message.target, Target::Task { .. })
                || !message.context_refs.is_empty()
                || !message.asset_refs.is_empty())
        {
            return Err(Error::InvalidInput(
                "temporary Agents cannot use tasks or pinned references",
            ));
        }
        if message.body.trim().is_empty()
            || message.body.len() > 65536
            || message.body.contains('\0')
        {
            return Err(Error::InvalidInput(
                "expected 1..65536 UTF-8 bytes of nonblank text without NUL",
            ));
        }
        if self.token().is_some_and(|s| message.body.contains(s)) {
            return Err(Error::InvalidInput("unexpected credential in message text"));
        }
        if !message.context_refs.is_empty() || !message.asset_refs.is_empty() {
            if message.context_refs.len() + message.asset_refs.len() > 16 {
                return Err(Error::InvalidInput(
                    "at most 16 pinned references per message",
                ));
            }
            if !message.context_refs.is_empty()
                && message.task_id.is_none()
                && !matches!(message.target, Target::Task { .. })
            {
                return Err(Error::InvalidInput("a context reference requires a task"));
            }
            let mut assets = std::collections::HashSet::new();
            for asset in &message.asset_refs {
                validate_segments(&[&asset.source_id, &asset.asset_id, &asset.version])?;
                if !assets.insert((&asset.source_id, &asset.asset_id, &asset.version)) {
                    return Err(Error::InvalidInput("duplicate asset pin"));
                }
            }
            let mut contexts = std::collections::HashSet::new();
            for context in &message.context_refs {
                validate_segments(&[&context.id])?;
                if context.version.get() > i64::MAX as u64 {
                    return Err(Error::InvalidInput("invalid context version"));
                }
                if !contexts.insert((&context.id, context.version)) {
                    return Err(Error::InvalidInput("duplicate context pin"));
                }
            }
            self.capabilities().await?.require("pinned_references")?;
        }
        let receipt = self
            .commit(
                Operation::SendMessage { group_id: group },
                key,
                message,
                roster_version,
            )
            .await?;
        if let Receipt::Accepted { thread_id, .. } = &receipt
            && message.thread_id.is_some_and(|id| id != *thread_id)
        {
            return Err(Error::OutcomeUnknown);
        }
        Ok(receipt)
    }

    pub async fn claim_item(
        &self,
        group_id: &str,
        task_id: &str,
        item_id: &str,
        key: &str,
        claim: &Claim,
    ) -> Result<Receipt> {
        if !valid_id(&claim.plan_rev) || claim.item_version.get() > i64::MAX as u64 {
            return Err(Error::InvalidInput("invalid plan revision or item version"));
        }
        self.commit(
            Operation::ClaimItem {
                group_id,
                task_id,
                item_id,
            },
            key,
            claim,
            None,
        )
        .await
    }

    fn command_request(
        &self,
        op: Operation<'_>,
        key: &str,
        body: &impl Serialize,
        roster: Option<&str>,
    ) -> Result<RequestBuilder> {
        let mut request = self.post(&op.path(), key, body)?;
        if let Some(version) = roster {
            request = request.header(reqwest::header::IF_MATCH, format!("\"{version}\""));
        }
        Ok(request)
    }

    async fn commit(
        &self,
        op: Operation<'_>,
        key: &str,
        body: &impl Serialize,
        roster: Option<&str>,
    ) -> Result<Receipt> {
        let request = self.command_request(op, key, body, roster)?;
        if roster.is_some() {
            self.require_group_key().await?;
        }
        let status = match op {
            Operation::SendMessage { .. } => StatusCode::CREATED,
            Operation::ClaimItem { .. } => StatusCode::OK,
        };
        self.write(request, status, |receipt| op.matches(receipt))
            .await
    }

    async fn write<T: DeserializeOwned + Serialize>(
        &self,
        request: RequestBuilder,
        status: StatusCode,
        matches: impl FnOnce(&T) -> bool,
    ) -> Result<T> {
        match self.json(request, status).await {
            Ok(receipt) if matches(&receipt) => Ok(receipt),
            // A gateway timeout or service failure may follow a successful commit.
            Err(
                e @ Error::Http {
                    status: 400..=407 | 409..=499,
                    ..
                },
            ) => Err(e),
            _ => Err(Error::OutcomeUnknown),
        }
    }

    pub async fn resolve(&self, op: Operation<'_>, key: &str) -> Result<Resolution> {
        validate_segments(&op.path())?;
        if let Some(me) = self.temporary()
            && !matches!(op, Operation::SendMessage { group_id } if group_id == me.group_id)
        {
            return Err(Error::Authentication);
        }
        let req = self.post(&["operations", "resolve"], key, &op)?;
        let resolution = self.json(req, StatusCode::OK).await?;
        if let Resolution::Committed { result } = &resolution
            && !op.matches(result)
        {
            return Err(Error::Protocol);
        }
        Ok(resolution)
    }
}

impl Target {
    fn validate(&self, group: &str, task: Option<&str>) -> Result<()> {
        match self {
            Self::Agent { id } => {
                if !valid_id(id) {
                    return Err(Error::InvalidInput("invalid agent identifier"));
                }
                if task.is_some_and(|t| !valid_id(t)) {
                    return Err(Error::InvalidInput("invalid task identifier"));
                }
            }
            Self::Group { id } => {
                if id != group || task.is_some() {
                    return Err(Error::InvalidInput(
                        "group target must match the group and cannot specify a task",
                    ));
                }
            }
            Self::Task { id } => {
                if !valid_id(id) || task.is_some_and(|t| t != id) {
                    return Err(Error::InvalidInput(
                        "invalid or conflicting task identifier",
                    ));
                }
            }
        }
        Ok(())
    }
}

impl<'a> Operation<'a> {
    fn path(self) -> Vec<&'a str> {
        match self {
            Self::SendMessage { group_id } => vec!["groups", group_id, "messages"],
            Self::ClaimItem {
                group_id,
                task_id,
                item_id,
            } => vec![
                "groups", group_id, "tasks", task_id, "items", item_id, "claim",
            ],
        }
    }

    fn matches(self, receipt: &Receipt) -> bool {
        match (self, receipt) {
            (Self::SendMessage { .. }, Receipt::Accepted { .. }) => true,
            (
                Self::ClaimItem { item_id, .. },
                Receipt::Claimed {
                    item_id: actual, ..
                },
            ) => item_id == actual,
            _ => false,
        }
    }
}

fn version(value: &str) -> Result<[u32; 3]> {
    let mut fields = value.split('.');
    let mut numbers = [0; 3];
    for n in &mut numbers {
        *n = fields
            .next()
            .and_then(|s| s.parse().ok())
            .ok_or(Error::Protocol)?;
    }
    fields
        .next()
        .is_none()
        .then_some(numbers)
        .ok_or(Error::Protocol)
}

fn bearer(token: &str) -> Result<HeaderValue> {
    if token.is_empty() || !token.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::Authentication);
    }
    let mut value =
        HeaderValue::from_str(&format!("Bearer {token}")).map_err(|_| Error::Authentication)?;
    value.set_sensitive(true);
    Ok(value)
}

// Even a syntactically valid ID or message could reflect an authorization
// header. Check only the typed, public fields, after JSON string unescaping.
fn echoes(public: &impl Serialize, token: &str) -> bool {
    use serde_json::Value;
    fn contains(value: &Value, token: &str) -> bool {
        match value {
            Value::String(s) => s.contains(token),
            Value::Array(items) => items.iter().any(|v| contains(v, token)),
            Value::Object(fields) => fields
                .iter()
                .any(|(k, v)| k.contains(token) || contains(v, token)),
            _ => false,
        }
    }
    match serde_json::to_value(public) {
        Ok(value) => contains(&value, token),
        Err(_) => true,
    }
}

fn identifier(value: &str) -> bool {
    (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

pub fn valid_id(value: &str) -> bool {
    identifier(value) && !matches!(value, "." | "..")
}

fn validate_segments(segments: &[&str]) -> Result<()> {
    if segments.iter().any(|s| !valid_id(s)) {
        return Err(Error::InvalidInput("invalid target identifier"));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
