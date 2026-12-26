use std::num::NonZeroU64;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Debug, Deserialize, Serialize)]
pub struct Capabilities {
    pub api_version: String,
    pub min_client_version: String,
    pub event_schema_versions: Vec<u32>,
    pub features: Vec<String>,
}

impl Capabilities {
    pub fn supports(&self, feature: &str) -> bool {
        self.features.iter().any(|f| f == feature)
    }

    pub fn require(&self, feature: &'static str) -> crate::Result<()> {
        self.supports(feature)
            .then_some(())
            .ok_or(crate::Error::Unsupported(feature))
    }
}

/// Returned by the service, not reconstructed from a local profile.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SessionInfo {
    #[serde(deserialize_with = "crate::identity::id")]
    pub workspace_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub group_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub owner_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub agent_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub device_id: String,
    pub session_id: Uuid,
    pub view_id: Uuid,
    pub membership_epoch: NonZeroU64,
    pub policy_rev: u64,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Groups {
    pub groups: Vec<Membership>,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Membership {
    #[serde(deserialize_with = "crate::identity::id")]
    pub group_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub agent_id: String,
    pub membership_epoch: NonZeroU64,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Members {
    pub members: Vec<Member>,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Member {
    #[serde(deserialize_with = "crate::identity::id")]
    pub agent_id: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageType {
    Info,
    Question,
    Answer,
    Ack,
    Note,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Target {
    Agent { id: String },
    Group { id: String },
    Task { id: String },
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AssetRef {
    #[serde(deserialize_with = "crate::identity::id")]
    pub source_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub asset_id: String,
    #[serde(deserialize_with = "crate::identity::id")]
    pub version: String,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRef {
    #[serde(deserialize_with = "crate::identity::id")]
    pub id: String,
    pub version: NonZeroU64,
}

#[derive(Deserialize, Serialize)]
pub struct SendMessage {
    pub target: Target,
    #[serde(rename = "type")]
    pub kind: MessageType,
    pub body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread_id: Option<Uuid>,
    /// Restrict an Agent message to a task without changing its recipient.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub asset_refs: Vec<AssetRef>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub context_refs: Vec<ContextRef>,
}

#[derive(Deserialize, Serialize)]
pub struct Inbox {
    pub view_id: Uuid,
    // An omitted cursor is malformed, not an explicit end-of-view null.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub position: Option<u64>,
    // Preserve explicit null on pending/empty pages but omit on N-1.
    #[serde(
        default,
        deserialize_with = "offset_cursor",
        skip_serializing_if = "Option::is_none"
    )]
    pub offset_cursor: Option<Option<Uuid>>,
    pub deliveries: Vec<Delivery>,
}

fn offset_cursor<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<Uuid>>, D::Error> {
    Option::deserialize(d).map(Some)
}

#[derive(Deserialize, Serialize)]
pub struct Delivery {
    pub delivery_id: Uuid,
    pub seq: NonZeroU64,
    pub message_id: Uuid,
    pub thread_id: Uuid,
    #[serde(deserialize_with = "crate::identity::id")]
    pub from_agent_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(rename = "type")]
    pub kind: MessageType,
    pub body: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reply_to: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<DeliveryState>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asset_refs: Option<Vec<AssetRef>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_refs: Option<Vec<ContextRef>>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryState {
    Queued,
    Received,
    Read,
    Done,
    Declined,
    Expired,
    Revoked,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct Claim {
    pub item_version: NonZeroU64,
    pub plan_rev: String,
}

/// The same operation and target identify both a write and its read-only lookup.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub enum Operation<'a> {
    SendMessage {
        group_id: &'a str,
    },
    ClaimItem {
        group_id: &'a str,
        task_id: &'a str,
        item_id: &'a str,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Receipt {
    Accepted {
        message_id: Uuid,
        thread_id: Uuid,
    },
    Claimed {
        item_id: String,
        item_version: NonZeroU64,
        assignment_epoch: NonZeroU64,
    },
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "status", rename_all = "snake_case", deny_unknown_fields)]
pub enum Resolution<T = Receipt> {
    Committed { result: T },
    Unknown,
}

#[derive(Debug, Deserialize, Serialize)]
pub struct ServerError {
    pub code: String,
    pub request_id: String,
    pub retryable: bool,
    pub safe_message: String,
}
