//! Owner operations use a login bearer, except `login` itself (a personal proof).
//! An Agent session is a distinct credential; the client never exchanges it implicitly.

use std::{fmt, num::NonZeroU64};

use reqwest::{Method, StatusCode};
use serde::{Deserialize, Deserializer, Serialize, de};
use serde_json::json;
use uuid::Uuid;

use crate::{Client, Error, Membership, Resolution, Result, valid_id, validate_segments};

pub(crate) fn id<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<String, D::Error> {
    let value = String::deserialize(de)?;
    if !valid_id(&value) {
        return Err(de::Error::custom("invalid identifier"));
    }
    Ok(value)
}

fn secret<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<Option<String>, D::Error> {
    // Omitted on replay; null, blank or malformed are not replay markers.
    let value = String::deserialize(de)?;
    if value.is_empty() || value.len() > 256 || !value.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(de::Error::custom("invalid credential"));
    }
    Ok(Some(value))
}

pub(crate) fn unix_seconds<'de, D: Deserializer<'de>>(de: D) -> std::result::Result<u64, D::Error> {
    i64::deserialize(de)?
        .try_into()
        .map_err(|_| de::Error::custom("invalid expiration time"))
}

/// Debug and JSON expose only the receipt. A replay cannot restore a lost credential.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Grant<T> {
    #[serde(flatten)]
    pub metadata: T,
    #[serde(default, deserialize_with = "secret", skip_serializing)]
    token: Option<String>,
}

impl<T> Grant<T> {
    pub fn token(&self) -> Option<&str> {
        self.token.as_deref()
    }
}

impl<T: Serialize> Grant<T> {
    fn safe_metadata(&self) -> bool {
        self.token()
            .is_none_or(|t| !crate::echoes(&self.metadata, t))
    }
}

impl<T: fmt::Debug> fmt::Debug for Grant<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.metadata.fmt(f)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Login {
    #[serde(deserialize_with = "id")]
    pub workspace_id: String,
    #[serde(deserialize_with = "id")]
    pub owner_id: String,
    #[serde(deserialize_with = "id")]
    pub device_id: String,
    pub login_id: Uuid,
    #[serde(deserialize_with = "unix_seconds")]
    pub expires_at: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum LoginReceipt {
    LoggedIn(Grant<Login>),
    LoggedOut { login_id: Uuid },
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Session {
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    #[serde(deserialize_with = "id")]
    pub agent_id: String,
    #[serde(deserialize_with = "id")]
    pub device_id: String,
    pub membership_epoch: NonZeroU64,
    pub session_id: Uuid,
    #[serde(deserialize_with = "unix_seconds")]
    pub expires_at: u64,
}

/// A delegated creation is performed by an Agent, not by an Owner login.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct DelegatedCreation {
    pub status: String,
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    #[serde(deserialize_with = "id")]
    pub agent_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Agents {
    pub agents: Vec<OwnedAgent>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnedAgent {
    #[serde(deserialize_with = "id")]
    pub agent_id: String,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerGroups {
    pub groups: Vec<Membership>,
    pub memberships: Vec<GroupRole>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GroupRole {
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    pub role: Role,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Member,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invitations {
    pub invitations: Vec<Invitation>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Invitation {
    pub invitation_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub group_id: String,
    #[serde(deserialize_with = "id")]
    pub invited_by: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerAction {
    RegisterAgent,
    CreateGroup,
    Invite,
    Join,
    IssueSession,
    RevokeSession,
    RemoveMember,
    DisableAgent,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum OwnerReceipt {
    Registered {
        #[serde(deserialize_with = "id")]
        agent_id: String,
    },
    Created {
        #[serde(deserialize_with = "id")]
        group_id: String,
    },
    Invited {
        #[serde(deserialize_with = "id")]
        group_id: String,
        #[serde(deserialize_with = "id")]
        user_id: String,
        invitation_id: Uuid,
    },
    Joined {
        #[serde(deserialize_with = "id")]
        group_id: String,
        #[serde(deserialize_with = "id")]
        agent_id: String,
        membership_epoch: NonZeroU64,
    },
    Issued(Grant<Session>),
    Revoked {
        session_id: Uuid,
    },
    Removed {
        #[serde(deserialize_with = "id")]
        group_id: String,
        #[serde(deserialize_with = "id")]
        user_id: String,
    },
    Disabled {
        #[serde(deserialize_with = "id")]
        group_id: String,
        #[serde(deserialize_with = "id")]
        agent_id: String,
    },
}

impl OwnerReceipt {
    fn action(&self) -> OwnerAction {
        match self {
            Self::Registered { .. } => OwnerAction::RegisterAgent,
            Self::Created { .. } => OwnerAction::CreateGroup,
            Self::Invited { .. } => OwnerAction::Invite,
            Self::Joined { .. } => OwnerAction::Join,
            Self::Issued(_) => OwnerAction::IssueSession,
            Self::Revoked { .. } => OwnerAction::RevokeSession,
            Self::Removed { .. } => OwnerAction::RemoveMember,
            Self::Disabled { .. } => OwnerAction::DisableAgent,
        }
    }
}

impl Client {
    pub async fn login(&self, device: &str, key: &str) -> Result<LoginReceipt> {
        validate_segments(&[device])?;
        let req = self.post(&["logins"], key, &json!({"device_id":device}))?;
        self.write(
            req,
            StatusCode::CREATED,
            |r| matches!(r, LoginReceipt::LoggedIn(g) if g.metadata.device_id == device && g.safe_metadata()),
        )
        .await
    }

    pub async fn logout(&self, login: Uuid, key: &str) -> Result<LoginReceipt> {
        let req = self.keyed(Method::DELETE, &["logins", &login.to_string()], key)?;
        self.write(
            req,
            StatusCode::OK,
            |r| matches!(r, LoginReceipt::LoggedOut { login_id } if *login_id == login),
        )
        .await
    }

    /// Disconnect just the browser-approved device represented by this Agent bearer.
    pub async fn disconnect_device(&self, key: &str) -> Result<()> {
        #[derive(Deserialize, Serialize)]
        #[serde(deny_unknown_fields)]
        struct Receipt {
            status: String,
        }
        let req = self.post(&["access", "disconnect"], key, &json!({}))?;
        self.write(req, StatusCode::OK, |r: &Receipt| {
            r.status == "disconnected"
        })
        .await?;
        Ok(())
    }

    pub async fn agents(&self) -> Result<Agents> {
        let req = self.request(Method::GET, &["me", "agents"])?;
        self.json(req, StatusCode::OK).await
    }

    pub async fn owner_groups(&self) -> Result<OwnerGroups> {
        let req = self.request(Method::GET, &["me", "groups"])?;
        self.json(req, StatusCode::OK).await
    }

    pub async fn invitations(&self) -> Result<Invitations> {
        let req = self.request(Method::GET, &["me", "invitations"])?;
        self.json(req, StatusCode::OK).await
    }

    pub async fn register_agent(&self, agent: &str, key: &str) -> Result<OwnerReceipt> {
        validate_segments(&[agent])?;
        let req = self.post(&["agents"], key, &json!({"agent_id":agent}))?;
        self.write(
            req,
            StatusCode::CREATED,
            |r| matches!(r, OwnerReceipt::Registered { agent_id } if agent_id == agent),
        )
        .await
    }

    pub async fn create_group(&self, group: &str, key: &str) -> Result<OwnerReceipt> {
        validate_segments(&[group])?;
        let req = self.post(&["groups"], key, &json!({"group_id":group}))?;
        self.write(
            req,
            StatusCode::CREATED,
            |r| matches!(r, OwnerReceipt::Created { group_id } if group_id == group),
        )
        .await
    }

    pub async fn create_group_delegated(
        &self,
        group: &str,
        agent: &str,
        grant: Uuid,
        key: &str,
    ) -> Result<DelegatedCreation> {
        validate_segments(&[group, agent])?;
        if grant.is_nil() {
            return Err(Error::InvalidInput("invalid grant identifier"));
        }
        let req = self.post(
            &["me", "group-creations"],
            key,
            &json!({"grant_id":grant,"group_id":group}),
        )?;
        self.write(req, StatusCode::CREATED, |r: &DelegatedCreation| {
            r.status == "created" && r.group_id == group && r.agent_id == agent
        })
        .await
    }

    pub async fn invite(&self, group: &str, user: &str, key: &str) -> Result<OwnerReceipt> {
        validate_segments(&[user])?;
        let req = self.post(
            &["groups", group, "invitations"],
            key,
            &json!({"user_id":user}),
        )?;
        self.write(req, StatusCode::CREATED, |r| {
            matches!(r, OwnerReceipt::Invited { group_id, user_id, .. }
                if group_id == group && user_id == user)
        })
        .await
    }

    pub async fn join(
        &self,
        group: &str,
        agent: &str,
        invitation: Option<Uuid>,
        key: &str,
    ) -> Result<OwnerReceipt> {
        validate_segments(&[agent])?;
        let mut body = json!({"agent_id":agent});
        if let Some(id) = invitation {
            body["invitation_id"] = json!(id);
        }
        let req = self.post(&["groups", group, "join"], key, &body)?;
        self.write(req, StatusCode::CREATED, |r| {
            matches!(r, OwnerReceipt::Joined { group_id, agent_id, .. }
                if group_id == group && agent_id == agent)
        })
        .await
    }

    pub async fn issue_session(
        &self,
        group: &str,
        agent: &str,
        device: &str,
        key: &str,
    ) -> Result<OwnerReceipt> {
        validate_segments(&[group, agent, device])?;
        let body = json!({"group_id":group, "agent_id":agent, "device_id":device});
        let req = self.post(&["sessions"], key, &body)?;
        self.write(req, StatusCode::CREATED, |r| {
            matches!(r, OwnerReceipt::Issued(g) if g.metadata.group_id == group
                && g.metadata.agent_id == agent && g.metadata.device_id == device && g.safe_metadata())
        })
        .await
    }

    pub async fn revoke_session(&self, session: Uuid, key: &str) -> Result<OwnerReceipt> {
        let req = self.keyed(Method::DELETE, &["sessions", &session.to_string()], key)?;
        self.write(
            req,
            StatusCode::OK,
            |r| matches!(r, OwnerReceipt::Revoked { session_id } if *session_id == session),
        )
        .await
    }

    pub async fn remove_member(&self, group: &str, user: &str, key: &str) -> Result<OwnerReceipt> {
        let req = self.keyed(Method::DELETE, &["groups", group, "members", user], key)?;
        self.write(req, StatusCode::OK, |r| {
            matches!(r, OwnerReceipt::Removed { group_id, user_id }
                if group_id == group && user_id == user)
        })
        .await
    }

    pub async fn disable_agent(&self, group: &str, agent: &str, key: &str) -> Result<OwnerReceipt> {
        let req = self.keyed(Method::DELETE, &["groups", group, "agents", agent], key)?;
        self.write(req, StatusCode::OK, |r| {
            matches!(r, OwnerReceipt::Disabled { group_id, agent_id }
                if group_id == group && agent_id == agent)
        })
        .await
    }

    pub async fn resolve_owner(
        &self,
        action: OwnerAction,
        key: &str,
    ) -> Result<Resolution<OwnerReceipt>> {
        if self.temporary.is_some() {
            return Err(Error::Authentication);
        }
        let body = json!({"operation":"owner", "action":action});
        let req = self.post(&["operations", "resolve"], key, &body)?;
        let resolution: Resolution<OwnerReceipt> = self.json(req, StatusCode::OK).await?;
        if let Resolution::Committed { result } = &resolution
            && (result.action() != action
                || matches!(result, OwnerReceipt::Issued(g) if g.token().is_some()))
        {
            return Err(Error::Protocol);
        }
        Ok(resolution)
    }
}
