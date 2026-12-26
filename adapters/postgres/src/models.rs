//! Optional lab model gateway. Every operation starts with a fresh authorized
//! Flow. No transaction, login token or prompt is kept in a dispatch ticket.

mod dispatch;
mod records;

use crate::{db_error, flow::Flow};
use ant_application::{Error, Hash, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;

pub use dispatch::{Context, Dispatch, Outcome, Ticket, admit, checkpoint, settle};
pub use records::{delete, detail, list};

pub const MOCK: &str = "openai-mock";

#[derive(Clone, Copy, Deserialize, Serialize, PartialOrd, Ord, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
#[repr(i16)]
pub enum Capture {
    Off,
    Trace,
    TraceContext,
}

impl Capture {
    fn level(value: i16) -> Self {
        match value {
            1 => Self::Trace,
            2 => Self::TraceContext,
            _ => Self::Off,
        }
    }
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
enum Grant {
    #[serde(rename = "model.route")]
    Route,
    #[serde(rename = "model.trace")]
    Trace,
    #[serde(rename = "model.context")]
    Context,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Selection {
    version: i64,
    // Null explicitly disables. Missing must not silently disable a session.
    #[serde(deserialize_with = "Option::deserialize")]
    model: Option<String>,
    grants: Vec<Grant>,
    capture: Capture,
}

#[derive(FromRow)]
struct Policy {
    mode: String,
    active: bool,
    version: i64,
    origin_hash: Option<Vec<u8>>,
    allow_trace: bool,
    allow_context: bool,
    capture: i16,
    ceiling: i16,
    retention_seconds: i32,
    requests_per_minute: i32,
    tokens_per_day: i32,
}

impl Policy {
    fn enabled(&self, origin: &Hash) -> bool {
        self.active && self.origin_hash.as_deref() == Some(origin.as_slice())
    }

    fn effective(&self) -> Capture {
        let grants = match (self.allow_trace, self.allow_context) {
            (true, true) => Capture::TraceContext,
            (true, false) => Capture::Trace,
            _ => Capture::Off,
        };
        grants.min(Capture::level(self.capture.min(self.ceiling)))
    }
}

// A positive session allowlist is essential: neither normal group membership
// nor an Owner login says anything about the isolation of this session.
async fn policy(f: &mut Flow, write: bool) -> Result<Option<Policy>> {
    f.require_owner().await?;
    if write {
        // Serialize writers before the shared policy read to avoid lock upgrades.
        sqlx::query("SELECT FROM model_sessions WHERE session_id=$1 FOR NO KEY UPDATE")
            .bind(f.session_id)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?;
    }
    let a = &f.actor;
    let result = sqlx::query_as::<_, Policy>(
        "SELECT m.mode,m.version,m.origin_hash,m.allow_trace,m.allow_context,m.capture,
                least(m.capture_max,r.capture_max) AS ceiling,
                r.enabled AND least(m.expires_at,r.expires_at)>clock_timestamp() AS active,
                r.retention_seconds,r.requests_per_minute,r.tokens_per_day
           FROM current_sessions s
           JOIN current_bindings b USING (workspace_id,group_id,agent_id,membership_epoch)
           JOIN model_routes r USING (workspace_id,group_id)
           JOIN model_sessions m USING (session_id)
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND b.owner_id=$5 AND s.session_id=$6 FOR SHARE OF m,r",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(f.session_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if result.as_ref().is_some_and(|p| p.mode != "normal") {
        return Err(Error::Forbidden);
    }
    Ok(result)
}

pub async fn settings(mut f: Flow, origin: Option<Hash>) -> Result<Value> {
    let policy = policy(&mut f, false).await?;
    let available = policy.as_ref().filter(|p| p.active && origin.is_some());
    let enabled = available.filter(|p| origin.is_some_and(|o| p.enabled(&o)));
    let mut grants = Vec::new();
    if let Some(p) = enabled {
        grants.push(Grant::Route);
        if p.allow_trace && p.ceiling >= 1 {
            grants.push(Grant::Trace);
            if p.allow_context && p.ceiling >= 2 {
                grants.push(Grant::Context);
            }
        }
    }
    let response = json!({
        "session_id":f.session_id, "available":available.is_some(),
        "version":policy.as_ref().map_or(0, |p| p.version),
        "model":enabled.map(|_| MOCK), "grants":grants,
        "capture":enabled.map_or(Capture::Off, Policy::effective),
        "capture_max":available.map_or(Capture::Off, |p| Capture::level(p.ceiling)),
        "retention_seconds":available.map_or(0, |p| p.retention_seconds),
    });
    f.finish(response).await
}

pub async fn configure(mut f: Flow, origin: Option<Hash>, input: Selection) -> Result<Value> {
    let p = policy(&mut f, true).await?.ok_or(Error::Forbidden)?;
    let route = input.grants.contains(&Grant::Route);
    let trace = input.grants.contains(&Grant::Trace);
    let context = input.grants.contains(&Grant::Context);
    if input.version < 0
        || input.grants.len() != usize::from(route) + usize::from(trace) + usize::from(context)
        || route != input.model.is_some()
    {
        return Err(Error::Invalid);
    }
    if (route && (!p.active || origin.is_none() || input.model.as_deref() != Some(MOCK)))
        || (trace && (!route || p.ceiling < 1))
        || (context && (!trace || p.ceiling < 2))
        || (input.capture >= Capture::Trace && !trace)
        || (input.capture == Capture::TraceContext && !context)
    {
        return Err(Error::Forbidden);
    }

    let target = format!("models/{}", f.session_id);
    let pin = origin.filter(|_| route);
    if let Some(old) = f
        .reserve("configure_models", &target, &(&input, pin))
        .await?
    {
        return f.finish(old).await;
    }
    if input.version != p.version {
        return Err(Error::Conflict);
    }
    // The exact, immutable session ID was locked and fully scoped by policy().
    let version: i64 = sqlx::query_scalar(
        "UPDATE model_sessions SET version=version+1,origin_hash=$2,allow_trace=$3,
                                   allow_context=$4,capture=$5
          WHERE session_id=$1 RETURNING version",
    )
    .bind(f.session_id)
    .bind(pin.as_ref().map(|v| v.as_slice()))
    .bind(trace)
    .bind(context)
    .bind(input.capture as i16)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"configured","version":version}))
        .await
}
