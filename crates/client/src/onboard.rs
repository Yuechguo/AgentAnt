//! Browser approval is a public, origin-pinned exchange. The device code is
//! never an Authorization header, a URL component, or part of a diagnostic.

use std::{
    num::NonZeroU64,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use reqwest::{RequestBuilder, StatusCode};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::json;
use uuid::Uuid;

use crate::{
    Client, Error, Grant, Result, Session, echoes,
    identity::{id, unix_seconds},
    valid_id, validate_segments,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    mode: String,
    #[serde(default)] // Non-intranet deployments advertise only their mode.
    origin: String,
}

impl Config {
    fn matches(&self, client: &Client) -> bool {
        self.mode == "intranet" && self.origin == client.origin.origin().ascii_serialization()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ticket {
    user_code: String,
    device_code: String,
    #[serde(deserialize_with = "unix_seconds")]
    expires_at: u64,
    interval_seconds: u64,
}

/// Public scope of a pending approval. Persist only alongside its private
/// device code, and check the origin again before a resumed exchange.
#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Enrollment {
    pub origin: String,
    pub device_id: String,
    pub agent_id: String,
    pub group_id: String,
    pub user_code: String,
    pub expires_at: u64,
    pub interval_seconds: u64,
}

impl Enrollment {
    pub fn valid_user_code(value: &str) -> bool {
        value.len() == 12
            && value
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
    }

    pub fn valid(&self, origin: &str, device_code: &str) -> bool {
        self.origin == origin
            && (origin.starts_with("https://")
                || origin
                    .strip_suffix('/')
                    .is_some_and(ant_ports::is_intranet_http_origin))
            && valid_id(&self.device_id)
            && valid_id(&self.agent_id)
            && valid_id(&self.group_id)
            && Self::valid_user_code(&self.user_code)
            && (1..=i64::MAX as u64).contains(&self.expires_at)
            && self.interval_seconds == 2
            && device_code.len() == 64
            && device_code
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && !echoes(self, device_code)
    }
}

/// Intentionally neither Debug nor Serialize.
pub struct DeviceChallenge {
    pub enrollment: Enrollment,
    pub device_code: String,
}

/// The login ID is a server-side revocation parent, **not** an Owner grant.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DeviceSession {
    #[serde(deserialize_with = "id")]
    pub workspace_id: String,
    #[serde(deserialize_with = "id")]
    pub owner_id: String,
    pub login_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub device_id: String,
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    #[serde(deserialize_with = "id")]
    pub agent_id: String,
    pub membership_epoch: NonZeroU64,
    pub session_id: Uuid,
    #[serde(deserialize_with = "unix_seconds")]
    pub expires_at: u64,
}

impl DeviceSession {
    pub fn valid(&self, token: &str) -> bool {
        (3..=48).contains(&self.owner_id.len())
            && self.owner_id.as_bytes()[0].is_ascii_lowercase()
            && self
                .owner_id
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
            && self.membership_epoch.get() <= i64::MAX as u64
            && !self.login_id.is_nil()
            && !self.session_id.is_nil()
            && self.login_id != self.session_id
            && (32..=256).contains(&token.len())
            && token.bytes().all(|b| b.is_ascii_graphic())
            && !token.starts_with("aart_")
            && !echoes(self, token)
    }
}

impl From<DeviceSession> for Session {
    fn from(s: DeviceSession) -> Self {
        Self {
            group_id: s.group_id,
            agent_id: s.agent_id,
            device_id: s.device_id,
            membership_epoch: s.membership_epoch,
            session_id: s.session_id,
            expires_at: s.expires_at,
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum DevicePoll {
    Pending {},
    WaitingForGroup {},
    Denied {},
    Ready(Grant<DeviceSession>),
}

impl DevicePoll {
    fn validate(&self, target: &Enrollment, device_code: &str, now: u64) -> Result<()> {
        if let Self::Ready(grant) = self {
            let session = &grant.metadata;
            let token = grant.token().ok_or(Error::Protocol)?;
            if session.agent_id != target.agent_id
                || session.group_id != target.group_id
                || session.device_id != target.device_id
                || session.expires_at <= now
                || !session.valid(token)
                || token.contains(device_code)
                || device_code.contains(token)
                || echoes(session, device_code)
            {
                return Err(Error::Protocol);
            }
        }
        Ok(())
    }
}

pub(super) fn now() -> Result<u64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .map_err(|_| Error::Protocol)
}

// Unlike a bearer, the poll credential is in the request body. Do not retain
// even structured error details that might reflect it. Responses are tiny.
async fn public<T: DeserializeOwned>(req: RequestBuilder, expected: StatusCode) -> Result<T> {
    let response = req.timeout(Duration::from_secs(15)).send().await?;
    public_response(response, expected, 16 * 1024).await
}

pub(super) async fn public_response<T: DeserializeOwned>(
    mut response: reqwest::Response,
    expected: StatusCode,
    limit: usize,
) -> Result<T> {
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        return Err(Error::Http {
            status: status.as_u16(),
            detail: None,
        });
    }
    if status != expected {
        return Err(Error::Protocol);
    }
    let mut bytes = crate::Zeroizing::new(Vec::new());
    while let Some(chunk) = response.chunk().await? {
        if bytes.len() + chunk.len() > limit {
            return Err(Error::Protocol);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Error::Protocol)
}

/// Constructed only after verifying the public configuration of this client.
pub struct DeviceAccess<'a>(&'a Client);

impl Client {
    /// Restricted to the enrolled session. Do not forward the rule to logs,
    /// the mailbox sender, an external handler or a model.
    pub async fn approved_listener(&self) -> Result<serde_json::Value> {
        if !self.supports_onboarding() || self.owner_proof.is_some() {
            return Err(Error::InvalidInput(
                "online --approved requires a pinned intranet Agent session",
            ));
        }
        let request = self.request(reqwest::Method::GET, &["me", "listener"])?;
        let rule = public(request, StatusCode::OK).await?;
        if self.reflects_credential(&rule) {
            return Err(Error::Protocol);
        }
        Ok(rule)
    }

    pub(super) async fn check_intranet(&self, other_mode: Error) -> Result<()> {
        if !self.supports_onboarding()
            || self.bearer.is_some()
            || self.owner_proof.is_some()
            || self.temporary.is_some()
        {
            return Err(Error::InvalidInput(
                "use a pinned, anonymous intranet client",
            ));
        }
        let req = self.http.get(self.endpoint(&["access", "config"])?);
        let config: Config = public(req, StatusCode::OK).await?;
        if config.mode != "intranet" {
            return Err(other_mode);
        }
        if !config.matches(self) {
            return Err(Error::Protocol);
        }
        Ok(())
    }

    pub async fn device_access(&self) -> Result<DeviceAccess<'_>> {
        self.check_intranet(Error::Protocol).await?;
        Ok(DeviceAccess(self))
    }
}

impl DeviceAccess<'_> {
    fn post(&self, endpoint: &str, key: &str, body: &impl Serialize) -> Result<RequestBuilder> {
        Ok(self
            .0
            .http
            .post(self.0.endpoint(&["access", endpoint])?)
            .header("Idempotency-Key", Client::key_header(key)?)
            .json(body))
    }

    pub async fn start(
        &self,
        device: &str,
        agent: &str,
        group: &str,
        key: &str,
    ) -> Result<DeviceChallenge> {
        validate_segments(&[device, agent, group])?;
        let body = json!({"device_id":device, "agent_id":agent, "group_id":group});
        let ticket: Ticket = public(self.post("devices", key, &body)?, StatusCode::CREATED).await?;
        let enrollment = Enrollment {
            origin: self.0.origin().to_owned(),
            device_id: device.to_owned(),
            agent_id: agent.to_owned(),
            group_id: group.to_owned(),
            user_code: ticket.user_code,
            expires_at: ticket.expires_at,
            interval_seconds: ticket.interval_seconds,
        };
        if !enrollment.valid(self.0.origin(), &ticket.device_code)
            || enrollment.expires_at <= now()?
        {
            return Err(Error::Protocol);
        }
        Ok(DeviceChallenge {
            enrollment,
            device_code: ticket.device_code,
        })
    }

    pub async fn poll(
        &self,
        target: &Enrollment,
        device_code: &str,
        key: &str,
    ) -> Result<DevicePoll> {
        if !target.valid(self.0.origin(), device_code) || target.expires_at <= now()? {
            return Err(Error::Authentication);
        }
        let req = self.post("poll", key, &json!({"device_code":device_code}))?;
        let result: DevicePoll = public(req, StatusCode::OK).await?;
        result.validate(target, device_code, now()?)?;
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ORIGIN: &str = "https://team.example:9443";

    fn enrollment() -> Enrollment {
        Enrollment {
            origin: format!("{ORIGIN}/"),
            device_id: "desk".into(),
            agent_id: "abc".into(),
            group_id: "mlse-team".into(),
            user_code: "012345ABCDEF".into(),
            expires_at: 60,
            interval_seconds: 2,
        }
    }

    #[tokio::test]
    async fn approval_requires_an_explicit_origin_and_never_follows_a_discovered_origin() {
        for client in [
            Client::new("http://127.0.0.1:1", None).unwrap(),
            Client::new(ORIGIN, Some("private-owner")).unwrap(),
        ] {
            assert!(matches!(
                client.device_access().await,
                Err(Error::InvalidInput(_))
            ));
        }
        let client = Client::new(ORIGIN, None).unwrap();
        for (mode, origin, valid) in [
            ("intranet", ORIGIN, true),
            ("intranet", "https://team.example", false),
            ("intranet", "https://team.example:9443/", false),
            ("enterprise", ORIGIN, false),
        ] {
            let config = Config {
                mode: mode.into(),
                origin: origin.into(),
            };
            assert_eq!(config.matches(&client), valid);
        }
        let access = DeviceAccess(&client);
        let request = access
            .post("poll", "poll-1", &json!({"device_code":"a".repeat(64)}))
            .unwrap()
            .build()
            .unwrap();
        assert_eq!(
            request.url().as_str(),
            format!("{ORIGIN}/ant/v1/access/poll")
        );
        assert_eq!(request.headers()["idempotency-key"], "poll-1");
        assert!(!request.headers().contains_key("authorization"));
        assert!(!request.headers().contains_key("x-owner-authorization"));
    }

    #[test]
    fn challenges_are_bound_to_the_origin_and_two_distinct_code_formats() {
        let mut target = enrollment();
        let code = "d".repeat(64);
        assert!(target.valid(&target.origin, &code));
        assert!(!target.valid("https://other.example/", &code));
        assert!(!target.valid(&target.origin, &code.to_uppercase()));
        assert!(!target.valid(&target.origin, &code[1..]));
        for bad in ["abc123", "123456ABCDEF0", "012345abcdef", "012345ABCDEG"] {
            assert!(!Enrollment::valid_user_code(bad));
        }
        target.interval_seconds = 0;
        assert!(!target.valid(&target.origin, &code));
    }

    #[test]
    fn only_a_matching_unexpired_session_can_be_saved_and_its_secret_is_never_emitted() {
        let target = enrollment();
        let code = "d".repeat(64);
        let token = "b".repeat(64);
        let response = json!({
            "status":"ready", "workspace_id":"intranet", "owner_id":"alice",
            "login_id":Uuid::new_v4(), "device_id":"desk", "agent_id":"abc",
            "group_id":"mlse-team", "membership_epoch":1, "session_id":Uuid::new_v4(),
            "expires_at":120, "token":token
        });
        let receipt: DevicePoll = serde_json::from_value(response.clone()).unwrap();
        receipt.validate(&target, &code, 1).unwrap();
        let public = json!(receipt);
        assert_eq!(public["status"], "ready");
        assert!(public.get("token").is_none());
        assert!(!format!("{receipt:?}").contains(&token));
        for (field, value) in [
            ("device_id", json!("other")),
            ("group_id", json!("other")),
            ("agent_id", json!("other")),
            ("expires_at", json!(1)),
            ("membership_epoch", json!(0)),
            ("session_id", json!(Uuid::nil())),
            ("owner_id", json!("bad/name")),
            ("workspace_id", json!(code)),
            ("workspace_id", json!(token)),
            ("token", json!(code)),
            ("token", json!(null)),
            ("owner_token", json!(token)),
        ] {
            let mut invalid = response.clone();
            invalid[field] = value;
            assert!(
                !serde_json::from_value::<DevicePoll>(invalid)
                    .is_ok_and(|r| r.validate(&target, &code, 1).is_ok()),
                "{field}"
            );
        }
        assert!(
            serde_json::from_value::<DevicePoll>(public)
                .unwrap()
                .validate(&target, &code, 1)
                .is_err()
        );
        for status in ["pending", "waiting_for_group", "denied"] {
            assert!(serde_json::from_value::<DevicePoll>(json!({"status":status})).is_ok());
            assert!(
                serde_json::from_value::<DevicePoll>(json!({"status":status,"token":token}))
                    .is_err()
            );
        }
    }
}
