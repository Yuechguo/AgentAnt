//! Account operations are authenticated separately from agent operations.
//! An account chooses an agent; an agent session cannot administer an account.

use super::{Error, Hash, Result, SessionKey, identifier, reads::Binding, valid_key};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Only non-secret operations may be looked up using an owner login.
#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    RegisterAgent,
    CreateGroup,
    Invite,
    Join,
    IssueSession,
    RevokeSession,
    RemoveMember,
    DisableAgent,
}

impl Action {
    pub fn name(self) -> &'static str {
        match self {
            Self::RegisterAgent => "register_agent",
            Self::CreateGroup => "create_group",
            Self::Invite => "invite",
            Self::Join => "join",
            Self::IssueSession => "issue_session",
            Self::RevokeSession => "revoke_session",
            Self::RemoveMember => "remove_member",
            Self::DisableAgent => "disable_agent",
        }
    }
}

/// Canonical intent includes the path target, never a supplied actor or bearer.
#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Login {
        device_id: String,
    },
    Logout {
        login_id: Uuid,
    },
    RegisterAgent {
        agent_id: String,
    },
    CreateGroup {
        group_id: String,
    },
    Invite {
        group_id: String,
        user_id: String,
    },
    Join {
        group_id: String,
        agent_id: String,
        invitation_id: Option<Uuid>,
    },
    IssueSession {
        group_id: String,
        agent_id: String,
        device_id: String,
    },
    RevokeSession {
        session_id: Uuid,
    },
    RemoveMember {
        group_id: String,
        user_id: String,
    },
    DisableAgent {
        group_id: String,
        agent_id: String,
    },
}

impl Command {
    pub fn name(&self) -> &'static str {
        match self {
            Self::Login { .. } => "login",
            Self::Logout { .. } => "logout",
            Self::RegisterAgent { .. } => Action::RegisterAgent.name(),
            Self::CreateGroup { .. } => Action::CreateGroup.name(),
            Self::Invite { .. } => Action::Invite.name(),
            Self::Join { .. } => Action::Join.name(),
            Self::IssueSession { .. } => Action::IssueSession.name(),
            Self::RevokeSession { .. } => Action::RevokeSession.name(),
            Self::RemoveMember { .. } => Action::RemoveMember.name(),
            Self::DisableAgent { .. } => Action::DisableAgent.name(),
        }
    }

    fn valid(&self) -> bool {
        match self {
            Self::Login { device_id } => identifier(device_id),
            Self::Logout { .. } | Self::RevokeSession { .. } => true,
            Self::RegisterAgent { agent_id } => identifier(agent_id),
            Self::CreateGroup { group_id } => identifier(group_id),
            Self::Invite { group_id, user_id } | Self::RemoveMember { group_id, user_id } => {
                identifier(group_id) && identifier(user_id)
            }
            Self::Join {
                group_id, agent_id, ..
            }
            | Self::DisableAgent { group_id, agent_id } => {
                identifier(group_id) && identifier(agent_id)
            }
            Self::IssueSession {
                group_id,
                agent_id,
                device_id,
            } => identifier(group_id) && identifier(agent_id) && identifier(device_id),
        }
    }
}

pub fn key_hash(key: &str) -> Result<Hash> {
    if !valid_key(key) {
        return Err(Error::Invalid);
    }
    Ok(Sha256::digest(key).into())
}

pub struct Intent {
    command: Command,
    pub key_hash: Hash,
    pub request_hash: Hash,
    pub request_id: Uuid,
}

impl Intent {
    pub fn new(command: Command, key: &str, request_id: Uuid) -> Result<Self> {
        if !command.valid() {
            return Err(Error::Invalid);
        }
        let bytes = serde_json::to_vec(&command).map_err(|_| Error::Invalid)?;
        Ok(Self {
            command,
            key_hash: key_hash(key)?,
            request_hash: Sha256::digest(bytes).into(),
            request_id,
        })
    }

    pub fn command(&self) -> &Command {
        &self.command
    }
}

/// This is the only result type that may be persisted or replayed.
#[derive(Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Receipt {
    LoggedIn {
        workspace_id: String,
        owner_id: String,
        device_id: String,
        login_id: Uuid,
        expires_at: i64,
    },
    LoggedOut {
        login_id: Uuid,
    },
    Registered {
        agent_id: String,
    },
    Created {
        group_id: String,
    },
    Invited {
        group_id: String,
        user_id: String,
        invitation_id: Uuid,
    },
    Joined {
        group_id: String,
        agent_id: String,
        membership_epoch: i64,
    },
    Issued {
        group_id: String,
        agent_id: String,
        device_id: String,
        membership_epoch: i64,
        session_id: Uuid,
        expires_at: i64,
    },
    Revoked {
        session_id: Uuid,
    },
    Removed {
        group_id: String,
        user_id: String,
    },
    Disabled {
        group_id: String,
        agent_id: String,
    },
}

#[derive(Serialize)]
pub struct Outcome {
    #[serde(flatten)]
    pub receipt: Receipt,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

impl From<Receipt> for Outcome {
    fn from(receipt: Receipt) -> Self {
        Self {
            receipt,
            token: None,
        }
    }
}

#[derive(Serialize)]
pub struct Invitation {
    pub invitation_id: Uuid,
    pub group_id: String,
    pub invited_by: String,
}

#[derive(Serialize)]
pub struct Membership {
    pub group_id: String,
    pub role: String,
}

#[derive(Serialize)]
pub struct Groups {
    pub groups: Vec<Binding>,
    /// Agent credentials can only see their selected binding.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub memberships: Option<Vec<Membership>>,
}

/// Separate from the client-supplied command and its idempotency digest.
/// The IdP adapter supplies only validated claims, never the access token or
/// an assertion about which workspace or Owner they should authorize.
pub enum Credential {
    Local(SessionKey),
    Introspected {
        issuer: String,
        subject_hash: Hash,
        expires_at: i64,
    },
}

#[async_trait]
pub trait IdentityStore {
    async fn apply(&self, credential: &SessionKey, intent: Intent) -> Result<Outcome> {
        self.apply_as(Credential::Local(credential.clone()), intent)
            .await
    }

    /// Authenticate, recheck access, mutate and record the receipt in one transaction.
    async fn apply_as(&self, credential: Credential, intent: Intent) -> Result<Outcome>;
    async fn lookup_owner(
        &self,
        login: &SessionKey,
        action: Action,
        key: Hash,
    ) -> Result<Option<Receipt>>;
    async fn my_agents(&self, login: &SessionKey) -> Result<Vec<String>>;
    async fn my_invitations(&self, login: &SessionKey) -> Result<Vec<Invitation>>;
    async fn my_groups(&self, credential: &SessionKey) -> Result<Groups>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_target_is_part_of_the_intent_but_a_retry_has_a_fresh_request_id() {
        let request = |name: &str| {
            Intent::new(
                Command::RemoveMember {
                    group_id: "routing".into(),
                    user_id: name.to_string(),
                },
                "intent-1",
                Uuid::new_v4(),
            )
        };
        let a = request("user-b").unwrap();
        let b = request("user-b").unwrap();
        assert_ne!(a.request_id, b.request_id);
        assert_eq!(a.request_hash, b.request_hash);
        assert_ne!(a.request_hash, request("user-c").unwrap().request_hash);
        for invalid in ["", ".", "..", "bad/path", "name with space"] {
            assert!(request(invalid).is_err());
        }
    }
}
