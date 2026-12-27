//! Native collaboration v1. Only typed, authenticated operations change state.
//! A mailbox message (even a byte-for-byte copy of an envelope) never does.

use crate::{AssetRef, Error, Result, identifier};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeSet;
use uuid::Uuid;

pub const PROTOCOL: &str = "agentant.workflow/1";
pub const MAX_STEPS: usize = 64;
pub const MAX_ATTEMPTS: i32 = 3;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub name: String,
    pub steps: Vec<Step>,
    pub timeout_seconds: i32,
    pub required: Option<i32>,
    #[serde(default)]
    pub allow_partial: bool,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    pub step_id: String,
    pub capability: String,
    pub version: String,
    pub provider: Option<String>,
    pub service_id: Option<Uuid>,
    pub input: Value,
    #[serde(default)]
    pub asset_refs: Vec<AssetRef>,
}

impl Spec {
    pub fn validate(&self) -> Result<i32> {
        let total = i32::try_from(self.steps.len()).map_err(|_| Error::Invalid)?;
        let required = self.required.unwrap_or(total);
        let mut ids = BTreeSet::new();
        if !identifier(&self.name)
            || self.steps.len() > MAX_STEPS
            || !(1..=total).contains(&required)
            || !(5..=604800).contains(&self.timeout_seconds)
            || serde_json::to_vec(self).map_err(|_| Error::Invalid)?.len() > 192 * 1024
        {
            return Err(Error::Invalid);
        }
        for step in &self.steps {
            if !identifier(&step.step_id)
                || !ids.insert(&step.step_id)
                || !identifier(&step.capability)
                || !identifier(&step.version)
                || step.provider.as_deref().is_some_and(|p| !identifier(p))
                || (step.service_id.is_some() && step.provider.is_none())
                || !step.input.is_object()
            {
                return Err(Error::Invalid);
            }
            pins(&step.asset_refs)?;
        }
        Ok(required)
    }
}

pub fn pins(refs: &[AssetRef]) -> Result<()> {
    if refs.len() > 16
        || refs.iter().collect::<BTreeSet<_>>().len() != refs.len()
        || refs.iter().any(|r| {
            !identifier(&r.source_id) || !identifier(&r.asset_id) || !identifier(&r.version)
        })
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// The registry schema is deliberately small: exact keys, all required, scalar
/// values only. No remote schema resolution, implicit coercion or executable DSL.
pub fn validate_fields(schema: &Value, data: &Value) -> Result<()> {
    let fields = schema.as_object().ok_or(Error::Invalid)?;
    let values = data.as_object().ok_or(Error::Invalid)?;
    if fields.is_empty()
        || fields.len() > 16
        || fields.len() != values.len()
        || data.to_string().len() > 16384
    {
        return Err(Error::Invalid);
    }
    for (key, kind) in fields {
        let v = values.get(key).ok_or(Error::Invalid)?;
        let valid = match kind.as_str() {
            Some("string") => v.as_str().is_some_and(|s| !s.contains('\0')),
            Some("integer") => v.is_i64() || v.is_u64(),
            Some("number") => v.is_number(),
            Some("boolean") => v.is_boolean(),
            _ => false,
        };
        if !valid || !identifier(key) {
            return Err(Error::Invalid);
        }
    }
    Ok(())
}

#[derive(Deserialize, Serialize)]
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
    Takeover {},
    Progress {
        lease_epoch: i64,
        percent: i32,
    },
    Result {
        lease_epoch: i64,
        output: Value,
        #[serde(default)]
        asset_refs: Vec<AssetRef>,
        usage: Option<Usage>,
    },
    Decline {
        lease_epoch: i64,
        reason: String,
    },
    Uncertain {
        lease_epoch: i64,
    },
    Correction {
        previous_id: Uuid,
        output: Value,
        #[serde(default)]
        asset_refs: Vec<AssetRef>,
    },
}

impl Action {
    pub fn epoch(&self) -> Option<i64> {
        match self {
            Self::Result { lease_epoch, .. }
            | Self::Decline { lease_epoch, .. }
            | Self::Uncertain { lease_epoch }
            | Self::Progress { lease_epoch, .. } => Some(*lease_epoch),
            _ => None,
        }
    }

    pub fn owner_only(&self) -> bool {
        matches!(self, Self::Correction { .. } | Self::Takeover {})
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub revision: i64,
    pub body: String,
    pub recipients: Vec<String>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub revision: i64,
    pub digest: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Control {
    pub revision: i64,
    pub action: Command,
}

#[derive(Deserialize, Serialize, Clone, Copy)]
#[serde(rename_all = "snake_case")]
pub enum Command {
    Pause,
    Resume,
    Cancel,
}

impl Command {
    pub fn next(self, current: &str) -> Result<&'static str> {
        match (self, current) {
            (Self::Pause, "running") => Ok("paused"),
            (Self::Resume, "paused") => Ok("running"),
            (Self::Cancel, "running" | "paused" | "ready" | "awaiting_approval") => Ok("cancelled"),
            _ => Err(Error::Conflict),
        }
    }
}

/// Quorum means successful results, not accepted messages or declines. An
/// uncertain external effect requires reconciliation even if enough peers replied.
pub fn converge(
    required: i32,
    partial: bool,
    results: i32,
    open: i32,
    uncertain: i32,
) -> &'static str {
    if uncertain > 0 {
        "running"
    } else if results >= required || (open == 0 && partial) {
        "ready"
    } else if open == 0 {
        "failed"
    } else {
        "running"
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn typed_input_is_closed_and_scalar() {
        let schema = json!({"n":"integer","ok":"boolean"});
        validate_fields(&schema, &json!({"ok":true,"n":2})).unwrap();
        for invalid in [
            json!({"ok":true}),
            json!({"ok":true,"n":2.1}),
            json!({"ok":true,"n":"2"}),
            json!({"ok":true,"n":2,"cmd":1}),
            json!({"ok":{},"n":2}),
        ] {
            assert_eq!(validate_fields(&schema, &invalid), Err(Error::Invalid));
        }
        assert!(serde_json::from_value::<Action>(json!({"action":"accept","owner":true})).is_err());
    }

    #[test]
    fn quorum_and_control_are_not_receipt_counts() {
        assert_eq!(converge(2, true, 1, 1, 0), "running");
        assert_eq!(converge(2, false, 2, 3, 0), "ready");
        assert_eq!(converge(2, true, 2, 0, 1), "running");
        assert_eq!(converge(2, false, 1, 0, 0), "failed");
        assert_eq!(converge(2, true, 1, 0, 0), "ready");
        assert_eq!(Command::Resume.next("published"), Err(Error::Conflict));
        assert_eq!(Command::Cancel.next("awaiting_approval"), Ok("cancelled"));
    }
}
