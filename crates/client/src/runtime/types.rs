use std::{collections::HashSet, num::NonZeroU64};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use uuid::Uuid;

use crate::{AssetRef, Error, Result, identity::id, valid_id, workflow::has_secret};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Interactive,
    Autonomous,
    Delegated,
}

#[derive(Serialize)]
pub struct GrantPolicy {
    pub service_id: Uuid,
    pub ttl_seconds: u32,
    pub max_calls: u16,
}

impl GrantPolicy {
    pub fn validate(&self) -> Result<()> {
        if !(60..=604_800).contains(&self.ttl_seconds) || !(1..=1000).contains(&self.max_calls) {
            return Err(Error::InvalidInput(
                "expected TTL 60..604800 and 1..1000 calls",
            ));
        }
        Ok(())
    }
}

// Only the mint endpoint can return Grant<GrantInfo>. All other response
// projections omit arbitrary server fields, including tokens and free text.
#[derive(Debug, Deserialize, Serialize)]
pub struct GrantInfo {
    pub grant_id: Uuid,
    pub service_id: Uuid,
    pub expires_at: u64,
    pub max_calls: u16,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct GrantStatus {
    #[serde(flatten)]
    pub grant: GrantInfo,
    pub used_calls: u16,
}

#[derive(Deserialize, Serialize)]
pub struct Grants {
    pub grants: Vec<GrantStatus>,
}

#[derive(Deserialize, Serialize)]
pub struct Revoked {
    pub grant_id: Uuid,
    pub status: String,
}

#[derive(Deserialize, Serialize)]
pub struct Heartbeat {
    pub service_id: Uuid,
    pub mode: Mode,
}

#[derive(Deserialize, Serialize)]
pub struct Request {
    pub run_id: Uuid,
    pub service_id: Uuid,
    pub request_id: Uuid,
    #[serde(deserialize_with = "id")]
    pub step_id: String,
    #[serde(deserialize_with = "id")]
    pub capability: String,
    #[serde(deserialize_with = "id")]
    pub version: String,
    #[serde(deserialize_with = "id")]
    pub requester: String,
    pub deadline: u64,
    #[serde(deserialize_with = "id")]
    pub status: String,
    pub attempts: u32,
    pub mode: Mode,
}

#[derive(Deserialize, Serialize)]
pub struct Queue {
    pub requests: Vec<Request>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub next_cursor: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
pub struct Details {
    #[serde(flatten)]
    pub request: Request,
    #[serde(deserialize_with = "id")]
    pub run_status: String,
    #[serde(deserialize_with = "id")]
    pub agent_id: String,
    pub progress: u8,
    pub updated_at: u64,
    pub input: Map<String, Value>,
    pub output: Option<Map<String, Value>>,
    pub reason: Option<String>,
    pub usage: Option<Usage>,
    pub asset_refs: Vec<AssetRef>,
    pub lease_epoch: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub lease_until: Option<u64>,
    pub message_id: Uuid,
    pub result_id: Option<Uuid>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Usage {
    pub tokens: u32,
    pub cost_micros: u64,
    pub duration_ms: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Action {
    Accept {},
    Progress {
        lease_epoch: NonZeroU64,
        percent: u8,
    },
    Result {
        lease_epoch: NonZeroU64,
        output: Map<String, Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        asset_refs: Vec<AssetRef>,
        #[serde(skip_serializing_if = "Option::is_none")]
        usage: Option<Usage>,
    },
    Decline {
        lease_epoch: NonZeroU64,
        reason: String,
    },
    Uncertain {
        lease_epoch: NonZeroU64,
    },
    Correction {
        previous_id: Uuid,
        output: Map<String, Value>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        asset_refs: Vec<AssetRef>,
    },
    Takeover {},
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub request_id: Uuid,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_epoch: Option<NonZeroU64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lease_until: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub percent: Option<u8>,
}

pub(super) fn valid_fields(fields: &Map<String, Value>) -> bool {
    (1..=16).contains(&fields.len())
        && fields.iter().all(|(k, v)| {
            valid_id(k) && matches!(v, Value::String(_) | Value::Number(_) | Value::Bool(_))
        })
        && serde_json::to_vec(fields).is_ok_and(|bytes| bytes.len() <= 16 * 1024)
}

pub(super) fn safe_payload(value: &Value) -> bool {
    fn suspect(value: &Value) -> bool {
        match value {
            Value::String(s) => {
                let lower = s.to_ascii_lowercase();
                s.contains('\0')
                    || [
                        "bearer ",
                        "authorization:",
                        "password=",
                        "token=",
                        "aart_",
                        "-----begin private key",
                    ]
                    .iter()
                    .any(|k| lower.contains(k))
            }
            Value::Array(items) => items.iter().any(suspect),
            Value::Object(fields) => fields.iter().any(|(key, v)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "cookie" | "set-cookie" | "api_key" | "apikey" | "grant_token"
                ) || suspect(v)
            }),
            _ => false,
        }
    }
    !has_secret(value) && !suspect(value)
}

impl Action {
    pub fn validate(&self) -> Result<()> {
        let valid = match self {
            Self::Progress { percent, .. } => (1..=99).contains(percent),
            Self::Decline { reason, .. } => !reason.trim().is_empty() && reason.len() <= 1024,
            Self::Result {
                output, asset_refs, ..
            }
            | Self::Correction {
                output, asset_refs, ..
            } => {
                let mut seen = HashSet::new();
                valid_fields(output)
                    && asset_refs.len() <= 16
                    && asset_refs.iter().all(|pin| {
                        valid_id(&pin.source_id)
                            && valid_id(&pin.asset_id)
                            && valid_id(&pin.version)
                            && seen.insert((&pin.source_id, &pin.asset_id, &pin.version))
                    })
            }
            _ => true,
        };
        if !valid || !safe_payload(&json!(self)) {
            return Err(Error::InvalidInput("invalid or sensitive runtime action"));
        }
        Ok(())
    }

    pub(super) fn accepts(&self, receipt: &Receipt) -> bool {
        let status = receipt.status.as_str();
        match self {
            Self::Accept {} | Self::Takeover {} => {
                status == "accepted"
                    && receipt.lease_epoch.is_some()
                    && receipt.lease_until.is_some()
            }
            Self::Progress { percent, .. } => {
                status == "progress" && receipt.percent == Some(*percent)
            }
            Self::Result { .. } => status == "result" && receipt.result_id.is_some(),
            Self::Decline { .. } => status == "declined" && receipt.result_id.is_some(),
            Self::Uncertain { .. } => status == "uncertain" && receipt.result_id.is_none(),
            Self::Correction { previous_id, .. } => {
                status == "result" && receipt.result_id.is_some_and(|id| id != *previous_id)
            }
        }
    }
}
