//! Quick join is a separate, pinned intranet exchange, never an Owner grant.

use std::{collections::HashSet, sync::Arc, time::Duration};

use base64::{Engine, engine::general_purpose::STANDARD};
use bytes::Bytes;
use reqwest::{Method, Request, StatusCode, header::CONTENT_TYPE};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    Client, Error, Result, Zeroizing, echoes,
    identity::{id, unix_seconds},
    onboard::{now, public_response},
    valid_id, validate_segments,
};

const FEATURE: &str = "group_key_join";
const MAX_TTL: u64 = 7 * 86400;

fn hex(value: &str, len: usize) -> bool {
    value.len() == len
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

pub fn temporary_id(id: &str) -> bool {
    id.strip_prefix("ga_").is_some_and(|s| hex(s, 32))
}

pub fn valid_roster_version(value: &str) -> bool {
    hex(value, 64)
}

fn text(value: &str, max: usize) -> bool {
    !value.trim().is_empty() && value.chars().count() <= max && !value.chars().any(char::is_control)
}

pub fn valid_join_profile(name: &str, description: &str) -> bool {
    name == name.trim()
        && description == description.trim()
        && text(name, 48)
        && text(description, 200)
}

fn valid_key(key: &str) -> bool {
    (1..=256).contains(&key.len()) && key.bytes().all(|b| b.is_ascii_graphic())
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Contact {
    Person {
        channel: String,
        alias: String,
    },
    Agent {
        #[serde(deserialize_with = "id")]
        group_id: String,
        #[serde(deserialize_with = "id")]
        agent_id: String,
    },
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GroupMode {
    Public,
    Private,
}

#[derive(Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum GroupState {
    Open,
    Paused,
    Full,
}

fn public_key_field<'de, D: Deserializer<'de>>(
    de: D,
) -> std::result::Result<Option<String>, D::Error> {
    String::deserialize(de).map(Some) // omission, not null, on closed/private cards
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupCard {
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    pub name: String,
    pub summary: String,
    pub mode: GroupMode,
    pub state: GroupState,
    pub ttl_seconds: u64,
    pub contacts: Vec<Contact>,
    #[serde(
        default,
        deserialize_with = "public_key_field",
        skip_serializing_if = "Option::is_none"
    )]
    pub group_key: Option<String>,
}

impl GroupCard {
    fn valid(&self) -> bool {
        let public = self.mode == GroupMode::Public && self.state == GroupState::Open;
        let valid_admission = match self.group_key.as_deref() {
            None => !public,
            Some(key) => {
                public
                    && key
                        .strip_prefix("pub:")
                        .and_then(|s| s.rsplit_once(':'))
                        .is_some_and(|(group, generation)| {
                            group == self.group_id
                                && (1..=19).contains(&generation.len())
                                && !generation.starts_with('0')
                                && generation.bytes().all(|b| b.is_ascii_digit())
                        })
            }
        };
        text(&self.name, 64)
            && self.summary.chars().count() <= 240
            && !self.summary.chars().any(char::is_control)
            && (3600..=MAX_TTL).contains(&self.ttl_seconds)
            && valid_admission
            && self.contacts.len() <= 4
            && (self.mode != GroupMode::Private
                || self.state == GroupState::Paused
                || !self.contacts.is_empty())
            && self.contacts.iter().all(|c| match c {
                Contact::Person { channel, alias } => text(channel, 80) && text(alias, 80),
                Contact::Agent { .. } => true,
            })
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DirectoryPage {
    pub groups: Vec<GroupCard>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<String>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Participant {
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    pub agent_id: String,
    pub kind: String,
    pub name: String,
    pub description: String,
    #[serde(deserialize_with = "unix_seconds")]
    pub joined_at: u64,
    #[serde(deserialize_with = "unix_seconds")]
    pub expires_at: u64,
}

impl Participant {
    pub fn valid(&self) -> bool {
        self.kind == "temporary"
            && temporary_id(&self.agent_id)
            && valid_id(&self.group_id)
            && valid_join_profile(&self.name, &self.description)
            && self.expires_at > self.joined_at
    }
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RosterMember {
    Registered {
        #[serde(deserialize_with = "id")]
        agent_id: String,
    },
    Temporary {
        agent_id: String,
        name: String,
        description: String,
        #[serde(deserialize_with = "unix_seconds")]
        expires_at: u64,
    },
}

impl RosterMember {
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Registered { agent_id } | Self::Temporary { agent_id, .. } => agent_id,
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Roster {
    pub group_id: String,
    pub roster_version: String,
    pub members: Vec<RosterMember>,
}

impl Roster {
    fn valid(&self, group: &str, me: Option<&Participant>) -> bool {
        if self.group_id != group
            || !valid_roster_version(&self.roster_version)
            || self.members.is_empty()
        {
            return false;
        }
        let mut seen = HashSet::new();
        let mut present = me.is_none();
        for member in &self.members {
            if !seen.insert(member.agent_id()) {
                return false;
            }
            if let RosterMember::Temporary {
                agent_id,
                name,
                description,
                expires_at,
            } = member
            {
                if !temporary_id(agent_id)
                    || !valid_join_profile(name, description)
                    || *expires_at == 0
                {
                    return false;
                }
                present |= me.is_some_and(|m| {
                    m.agent_id == *agent_id
                        && m.name == *name
                        && m.description == *description
                        && m.expires_at == *expires_at
                });
            }
        }
        present
    }
}

// A private store record can serialize the key. No public receipt, Debug
// implementation, bearer conversion or generic signing API can expose it.
#[derive(Clone)]
struct PrivateKey(Arc<Zeroizing<Vec<u8>>>);

impl Serialize for PrivateKey {
    fn serialize<S: Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.serialize_str(&Zeroizing::new(STANDARD.encode(self.0.as_slice())))
    }
}

impl<'de> Deserialize<'de> for PrivateKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> std::result::Result<Self, D::Error> {
        let invalid = || de::Error::custom("invalid signing key");
        let encoded = Zeroizing::new(String::deserialize(d)?);
        let key = Zeroizing::new(STANDARD.decode(encoded.as_bytes()).map_err(|_| invalid())?);
        ant_signatures::public_key(&key).map_err(|_| invalid())?;
        Ok(Self(Arc::new(key)))
    }
}

impl PrivateKey {
    fn sign(&self, request: &mut Request) -> Result<()> {
        let mut headers = std::mem::take(request.headers_mut());
        if ant_signatures::has_signature(&headers) {
            return Err(Error::Authentication);
        }
        let body = match request.body() {
            None => &[][..],
            Some(body) => body.as_bytes().ok_or(Error::Protocol)?,
        };
        ant_signatures::sign(
            &self.0,
            request.method().as_str(),
            request.url().as_str(),
            &mut headers,
            body,
        )
        .map_err(|_| Error::Authentication)?;
        for name in ["signature", "signature-input", "content-digest"] {
            if let Some(value) = headers.get_mut(name) {
                value.set_sensitive(true);
            }
        }
        *request.headers_mut() = headers;
        Ok(())
    }
}

/// For private persistence only. The digest pins the exact original request
/// (including its fresh public key) without saving either kind of group-key.
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PendingJoin {
    origin: String,
    group_id: String,
    name: String,
    description: String,
    private_key: PrivateKey,
    request_id: Uuid,
    digest: [u8; 32],
    pub expires_at: u64,
}

impl PendingJoin {
    pub fn matches(&self, group: &str, name: &str, description: &str) -> bool {
        self.group_id == group && self.name == name && self.description == description
    }

    pub fn request_id(&self) -> Uuid {
        self.request_id
    }

    fn check(&self, client: &Client) -> Result<()> {
        if self.origin != client.origin()
            || !valid_id(&self.group_id)
            || !valid_join_profile(&self.name, &self.description)
            || self.request_id.is_nil()
            || self.expires_at <= now()?
        {
            return Err(Error::Authentication);
        }
        Ok(())
    }

    fn body(&self, group_key: &str) -> Result<Bytes> {
        #[derive(Serialize)]
        struct Body<'a> {
            name: &'a str,
            description: &'a str,
            public_key: String,
            group_key: &'a str,
        }
        if !valid_key(group_key)
            || self.name.contains(group_key)
            || self.description.contains(group_key)
        {
            return Err(Error::InvalidInput("invalid group-key or profile"));
        }
        let body = Body {
            name: &self.name,
            description: &self.description,
            public_key: ant_signatures::public_key(&self.private_key.0)
                .map_err(|_| Error::Authentication)?,
            group_key,
        };
        let bytes = serde_json::to_vec(&body).map_err(|_| Error::Protocol)?;
        Ok(Bytes::from_owner(Zeroizing::new(bytes)))
    }

    fn finish(&self, participant: Participant) -> Result<TemporaryIdentity> {
        if !participant.valid()
            || participant.expires_at <= now()?
            || !self.matches(
                &participant.group_id,
                &participant.name,
                &participant.description,
            )
        {
            return Err(Error::Protocol);
        }
        Ok(TemporaryIdentity {
            origin: self.origin.clone(),
            private_key: self.private_key.clone(),
            participant,
        })
    }
}

/// Private persistence record. Emit only `participant`, never this wrapper.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TemporaryIdentity {
    origin: String,
    private_key: PrivateKey,
    pub participant: Participant,
}

impl TemporaryIdentity {
    pub(super) fn authorize(&self, method: &Method, path: &[&str]) -> Result<()> {
        let allowed = match (method.as_str(), path) {
            ("GET" | "DELETE", ["access", "participant"])
            | ("GET", ["events"])
            | ("POST", ["operations", "resolve"]) => true,
            (method, ["groups", group, rest @ ..]) if *group == self.participant.group_id => {
                matches!(
                    (method, rest),
                    (
                        "GET",
                        ["roster"]
                            | ["inbox"]
                            | ["threads"]
                            | ["threads", _, "messages"]
                            | ["messages", _, "receipts"]
                    ) | (
                        "POST",
                        ["messages"] | ["inbox", "offset"] | ["deliveries", _, "receipts"]
                    )
                )
            }
            _ => false,
        };
        if !allowed || self.participant.expires_at <= now()? {
            return Err(Error::Authentication);
        }
        Ok(())
    }

    pub(super) fn sign(&self, request: &mut Request) -> Result<()> {
        if self.origin != request.url().origin().ascii_serialization() + "/" {
            return Err(Error::Authentication);
        }
        let path = request
            .url()
            .path()
            .strip_prefix("/ant/v1/")
            .ok_or(Error::Authentication)?;
        self.authorize(request.method(), &path.split('/').collect::<Vec<_>>())?;
        self.private_key.sign(request)
    }
}

/// Constructed only after checking the fixed origin and advertised feature.
pub struct GroupAccess<'a>(&'a Client);

impl Client {
    pub async fn group_access(&self) -> Result<GroupAccess<'_>> {
        let missing = |err| match err {
            Error::Http { status: 404, .. } => Error::Unsupported(FEATURE),
            other => other,
        };
        self.check_intranet(Error::Unsupported(FEATURE))
            .await
            .map_err(missing)?;
        self.capabilities()
            .await
            .map_err(missing)?
            .require(FEATURE)?;
        Ok(GroupAccess(self))
    }

    pub(super) async fn require_group_key(&self) -> Result<()> {
        if self.temporary.is_none() {
            let anonymous = Self {
                bearer: None,
                owner_proof: None,
                ..self.clone()
            };
            anonymous.group_access().await?;
        }
        Ok(())
    }

    pub fn temporary(&self) -> Option<&Participant> {
        self.temporary
            .as_ref()
            .map(|identity| &identity.participant)
    }

    pub async fn participant(&self) -> Result<Participant> {
        let me = self.temporary().ok_or(Error::Authentication)?;
        let req = self.request(Method::GET, &["access", "participant"])?;
        let current: Participant = self.json(req, StatusCode::OK).await?;
        if &current != me || current.expires_at <= now()? {
            return Err(Error::Authentication);
        }
        Ok(current)
    }

    pub async fn leave(&self, key: &str) -> Result<()> {
        #[derive(Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        struct Left {
            status: String,
        }
        self.temporary().ok_or(Error::Authentication)?;
        let req = self.keyed(Method::DELETE, &["access", "participant"], key)?;
        self.write(req, StatusCode::OK, |r: &Left| r.status == "left")
            .await?;
        Ok(())
    }

    pub async fn roster(&self, group: &str) -> Result<Roster> {
        let req = self.request(Method::GET, &["groups", group, "roster"])?;
        self.require_group_key().await?;
        let roster: Roster = self.json(req, StatusCode::OK).await?;
        roster
            .valid(group, self.temporary())
            .then_some(roster)
            .ok_or(Error::Protocol)
    }
}

impl GroupAccess<'_> {
    pub async fn discover(&self, limit: u8, after: Option<&str>) -> Result<DirectoryPage> {
        if !(1..=50).contains(&limit) || after.is_some_and(|s| !valid_id(s)) {
            return Err(Error::InvalidInput("invalid directory page"));
        }
        let mut req = self
            .0
            .http
            .get(self.0.endpoint(&["access", "groups"])?)
            .query(&[("limit", limit)]);
        if let Some(id) = after {
            req = req.query(&[("after", id)]);
        }
        let response = req.timeout(Duration::from_secs(15)).send().await?;
        let page: DirectoryPage = public_response(response, StatusCode::OK, 512 * 1024).await?;
        if page.groups.len() > usize::from(limit)
            || page.groups.iter().any(|c| !c.valid())
            || page
                .groups
                .windows(2)
                .any(|p| p[0].group_id >= p[1].group_id)
            || after.is_some_and(|a| {
                page.groups
                    .first()
                    .is_some_and(|c| c.group_id.as_str() <= a)
            })
            || page
                .next_cursor
                .as_ref()
                .is_some_and(|cursor| page.groups.last().is_none_or(|c| c.group_id != *cursor))
        {
            return Err(Error::Protocol);
        }
        Ok(page)
    }

    pub async fn group(&self, group: &str) -> Result<GroupCard> {
        validate_segments(&[group])?;
        let mut after = None;
        for _ in 0..100 {
            let page = self.discover(50, after.as_deref()).await?;
            if let Some(card) = page.groups.into_iter().find(|c| c.group_id == group) {
                return Ok(card);
            }
            after = page.next_cursor;
            if after.as_deref().is_none_or(|cursor| cursor >= group) {
                return Err(Error::Http {
                    status: 404,
                    detail: None,
                });
            }
        }
        Err(Error::Protocol)
    }

    pub fn begin_join(
        &self,
        group: &str,
        name: &str,
        description: &str,
        group_key: &str,
    ) -> Result<PendingJoin> {
        validate_segments(&[group])?;
        if !valid_join_profile(name, description) {
            return Err(Error::InvalidInput("invalid name or description"));
        }
        let private = ant_signatures::generate().map_err(|_| Error::Authentication)?;
        let mut attempt = PendingJoin {
            origin: self.0.origin().to_owned(),
            group_id: group.to_owned(),
            name: name.to_owned(),
            description: description.to_owned(),
            private_key: PrivateKey(Arc::new(Zeroizing::new(private))),
            request_id: Uuid::new_v4(),
            digest: [0; 32],
            expires_at: now()? + MAX_TTL,
        };
        attempt.digest = Sha256::digest(attempt.body(group_key)?).into();
        Ok(attempt)
    }

    /// Check for a committed seat before looking up the current key or capacity.
    pub async fn recover(&self, attempt: &PendingJoin) -> Result<Option<TemporaryIdentity>> {
        attempt.check(self.0)?;
        let mut req = self
            .0
            .http
            .get(self.0.endpoint(&["access", "participant"])?)
            .timeout(Duration::from_secs(15))
            .build()?;
        attempt.private_key.sign(&mut req)?;
        let response = self.0.http.execute(req).await?;
        match public_response(response, StatusCode::OK, 16 * 1024).await {
            Ok(me) => attempt.finish(me).map(Some),
            Err(Error::Http {
                status: 401 | 404, ..
            }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn join_request(&self, attempt: &PendingJoin, group_key: &str) -> Result<Request> {
        attempt.check(self.0)?;
        let body = attempt.body(group_key)?;
        if Sha256::digest(&body)[..] != attempt.digest {
            return Err(Error::InvalidInput(
                "pending join requires the original parameters and key",
            ));
        }
        let mut req = self
            .0
            .http
            .post(
                self.0
                    .endpoint(&["access", "groups", &attempt.group_id, "join"])?,
            )
            .header(
                "Idempotency-Key",
                Client::key_header(&attempt.request_id.to_string())?,
            )
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .timeout(Duration::from_secs(15))
            .build()?;
        attempt.private_key.sign(&mut req)?;
        Ok(req)
    }

    pub async fn join(&self, attempt: &PendingJoin, group_key: &str) -> Result<TemporaryIdentity> {
        let req = self.join_request(attempt, group_key)?;
        let response = self
            .0
            .http
            .execute(req)
            .await
            .map_err(|_| Error::OutcomeUnknown)?;
        match public_response::<Participant>(response, StatusCode::CREATED, 16 * 1024).await {
            Ok(me) if !echoes(&me, group_key) => {
                attempt.finish(me).map_err(|_| Error::OutcomeUnknown)
            }
            Err(
                e @ Error::Http {
                    status: 400..=407 | 409..=499,
                    ..
                },
            ) => Err(e),
            _ => Err(Error::OutcomeUnknown),
        }
    }

    pub fn connect(&self, identity: TemporaryIdentity) -> Result<Client> {
        if identity.origin != self.0.origin()
            || !identity.participant.valid()
            || identity.participant.expires_at <= now()?
        {
            return Err(Error::Authentication);
        }
        Ok(Client {
            temporary: Some(Arc::new(identity)),
            ..self.0.clone()
        })
    }
}

#[cfg(test)]
mod tests;
