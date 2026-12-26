use super::{Capture, policy};
use crate::{
    db_error,
    flow::{AssetRef, Flow, valid_id},
};
use ant_application::{Error, Hash, Result};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

// Closed grammar rather than a denylist of secret-looking words. Even a
// successful match retains only the position of the template, never N.
const LABELS: [&str; 3] = ["window_ms", "build", "sample"];

pub(super) fn redact(message: &str, excerpt: &str) -> Option<i16> {
    let (name, value) = excerpt.split_once('=')?;
    if !(1..=8).contains(&value.len())
        || !value.bytes().all(|b| b.is_ascii_digit())
        || !message.split_ascii_whitespace().any(|s| s == excerpt)
    {
        return None;
    }
    LABELS.iter().position(|s| *s == name).map(|i| i as i16 + 1)
}

#[derive(FromRow)]
pub(super) struct Approval {
    pub approval_id: Uuid,
    pub capture_max: i16,
    source_id: String,
    asset_id: String,
    version: String,
}

pub(super) enum Lookup<'a> {
    Reference(&'a AssetRef),
    Pin(Uuid),
}

pub(super) async fn publication(f: &mut Flow, lookup: Lookup<'_>) -> Result<Option<Approval>> {
    let (pin, asset) = match lookup {
        Lookup::Reference(r) => {
            if !valid_id(&r.source_id) || !valid_id(&r.asset_id) || !valid_id(&r.version) {
                return Err(Error::Invalid);
            }
            (None, Some(r))
        }
        Lookup::Pin(id) => (Some(id), None),
    };
    let a = &f.actor;
    sqlx::query_as(
        "SELECT p.approval_id,p.capture_max,p.source_id,p.asset_id,p.version
           FROM model_publications p JOIN readable_assets v
                USING (workspace_id,group_id,source_id,asset_id,version,binding_id,run_id)
          WHERE workspace_id=$1 AND group_id=$2 AND v.agent_id=$3 AND v.membership_epoch=$4
            AND p.expires_at>clock_timestamp()
            AND (p.approval_id=$5 OR (p.source_id=$6 AND p.asset_id=$7 AND p.version=$8))
          FOR SHARE OF p",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(pin)
    .bind(asset.map(|r| &r.source_id))
    .bind(asset.map(|r| &r.asset_id))
    .bind(asset.map(|r| &r.version))
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)
}

async fn fragment(f: &mut Flow, label: i16, approval: Option<Uuid>) -> Result<Value> {
    let Some(name) = LABELS.get((label - 1) as usize) else {
        return Ok(Value::Null);
    };
    let asset = if let Some(id) = approval {
        let Some(pin) = publication(f, Lookup::Pin(id))
            .await?
            .filter(|p| p.capture_max == 2)
        else {
            // Never fall back to a newer run, an older snapshot or an unpinned label.
            return Ok(Value::Null);
        };
        Some(AssetRef {
            source_id: pin.source_id,
            asset_id: pin.asset_id,
            version: pin.version,
        })
    } else {
        None
    };
    Ok(json!({"excerpt":format!("{name}=[redacted]"), "asset":asset}))
}

pub async fn list(mut f: Flow, after: Option<Uuid>) -> Result<Value> {
    policy(&mut f, false).await?;
    let a = &f.actor;
    // The view enforces expiry even if no client has yet triggered reclamation.
    sqlx::query("DELETE FROM model_traces WHERE session_id=$1 AND expires_at<=clock_timestamp()")
        .bind(f.session_id)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT metadata FROM model_trace_metadata
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND owner_id=$5 AND session_id=$6
            AND ($7::uuid IS NULL OR (started_at,trace_id)<
                (SELECT started_at,trace_id FROM model_trace_metadata WHERE session_id=$6 AND trace_id=$7))
          ORDER BY started_at DESC,trace_id DESC LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(f.session_id)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let cursor = (rows.len() > 50).then(|| rows[49]["trace_id"].clone());
    rows.truncate(50);
    f.finish(json!({"traces":rows,"next_cursor":cursor})).await
}

pub async fn detail(mut f: Flow, origin: Option<Hash>, id: Uuid) -> Result<Value> {
    let policy = policy(&mut f, false).await?;
    let a = &f.actor;
    let (trace, version, label, pin): (Value, i64, Option<i16>, Option<Uuid>) = sqlx::query_as(
        "SELECT metadata,grant_version,label,approval_id FROM model_trace_metadata
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND owner_id=$5 AND session_id=$6 AND trace_id=$7",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(f.session_id)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let context = match (label, policy, origin) {
        (Some(label), Some(p), Some(o))
            if p.enabled(&o) && p.version == version && p.effective() == Capture::TraceContext =>
        {
            fragment(&mut f, label, pin).await?
        }
        _ => Value::Null,
    };
    f.finish(json!({"trace":trace,"context":context})).await
}

pub async fn delete(mut f: Flow, id: Uuid) -> Result<Value> {
    policy(&mut f, false).await?;
    let target = format!("models/{}/traces/{id}", f.session_id);
    if let Some(old) = f.reserve("delete_model_trace", &target, &id).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    sqlx::query(
        "DELETE FROM model_traces
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND owner_id=$5 AND session_id=$6 AND trace_id=$7 RETURNING trace_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(f.session_id)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    f.finish(json!({"status":"deleted","trace_id":id})).await
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn only_a_complete_visible_allowlisted_token_can_yield_a_template() {
        assert_eq!(redact("lab: a build=135 b", "build=135"), Some(2));
        assert_eq!(redact("lab: a build=135 b", "build=13"), None);
        assert_eq!(redact("lab: a build=135 b", "window_ms=135"), None);
        for invalid in [
            "secret=1",
            "build=",
            "sample=9x",
            "build=123456789",
            "sample=1\n",
        ] {
            assert_eq!(redact(&format!("lab: {invalid}"), invalid), None);
        }
    }
}
