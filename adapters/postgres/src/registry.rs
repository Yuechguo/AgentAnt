//! Group-scoped capability declarations. An entry is not a tool, a runtime
//! credential or a grant to read the asset it references.

mod access;
mod catalog;

pub use access::{AccessFilter, AccessRequest, Decision, ask, decide, requests};
pub use catalog::{Publish, Search, details, directory, publish, withdraw};

use crate::{
    Principal, Tx, db_error,
    flow::{Flow, valid_id},
};
use ant_application::{AssetRef, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

// Internal only. In particular invoke permission is not permission to return
// the description, schemas or pin in a directory response.
#[derive(FromRow)]
pub(crate) struct Service {
    pub service_id: Uuid,
    pub agent_id: String,
    pub membership_epoch: i64,
    pub mode: String,
    pub replay_safe: bool,
    #[sqlx(json(nullable))]
    pub asset: Option<AssetRef>,
    pub input_schema: Value,
    pub output_schema: Value,
    capability: String,
    version: String,
    kind: String,
    role: Option<String>,
    description: String,
    hourly_limit: i32,
    online: bool,
    accepting: bool,
    load: i32,
    can_read: bool,
    can_invoke: bool,
}

#[derive(FromRow)]
struct Candidate {
    id: Uuid,
    #[sqlx(json(nullable))]
    asset: Option<AssetRef>,
}

// Freeze the publication pointers and upstream rights, including dependencies
// of a library version. Always consult the live projection in a fresh statement
// after waiting. No asset body is copied into the registry.
async fn lock_pins(tx: &mut Tx, a: &Principal, pins: &[&AssetRef]) -> Result<()> {
    if pins.is_empty() {
        return Ok(());
    }
    let sources: Vec<_> = pins.iter().map(|p| p.source_id.as_str()).collect();
    sqlx::query(
        "SELECT FROM source_catalog c JOIN source_bindings b USING (workspace_id,group_id,source_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND b.withdrawn_at IS NULL AND b.task_id IS NULL
            AND (c.source_id=ANY($3::text[]) OR 'library'=ANY($3::text[]))
          ORDER BY c.source_id,b.binding_id FOR SHARE OF c,b",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&sources)
    .execute(&mut **tx).await.map_err(db_error)?;
    if sources.contains(&"library") {
        sqlx::query(
            "SELECT FROM library_versions v
               JOIN jsonb_to_recordset($3) AS p(source_id text,asset_id text,version text)
                 ON p.source_id='library' AND v.asset_id::text=p.asset_id AND v.version::text=p.version
              WHERE v.workspace_id=$1 AND v.group_id=$2
              ORDER BY v.asset_id,v.version FOR SHARE OF v",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(Json(pins))
        .execute(&mut **tx).await.map_err(db_error)?;
    }
    Ok(())
}

async fn lock_page(tx: &mut Tx, a: &Principal, rows: &[Candidate]) -> Result<Vec<Uuid>> {
    let pins: Vec<_> = rows.iter().filter_map(|r| r.asset.as_ref()).collect();
    lock_pins(tx, a, &pins).await?;
    Ok(rows.iter().map(|r| r.id).collect())
}

// Exclusive service locks fence withdrawal and grant changes. A KEY SHARE
// reader can still heartbeat (non-key UPDATE), including via Runtime::session.
async fn lock_provider(f: &mut Flow, id: Uuid) -> Result<bool> {
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT withdrawn_at IS NULL FROM registry_services
          WHERE (workspace_id,group_id,agent_id,membership_epoch,service_id)=($1,$2,$3,$4,$5)
          FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

async fn visible(tx: &mut Tx, a: &Principal, id: Uuid) -> Result<Service> {
    let row = sqlx::query_as::<_, Candidate>(
        "SELECT s.service_id AS id,s.asset FROM registry_services s
           JOIN current_bindings p USING (workspace_id,group_id,agent_id,membership_epoch)
           JOIN live_registry v USING (workspace_id,group_id,service_id)
          WHERE (v.workspace_id,v.group_id,v.viewer_id,v.viewer_epoch,v.service_id)=($1,$2,$3,$4,$5)
          FOR KEY SHARE OF s FOR SHARE OF p",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if let Some(pin) = &row.asset {
        lock_pins(tx, a, &[pin]).await?;
    }
    sqlx::query_as(
        "SELECT * FROM live_registry
          WHERE (workspace_id,group_id,viewer_id,viewer_epoch,service_id)=($1,$2,$3,$4,$5)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

pub(crate) async fn owned(tx: &mut Tx, provider: &Principal, id: Uuid) -> Result<Service> {
    let s = visible(tx, provider, id).await?;
    if s.agent_id != provider.agent_id || s.membership_epoch != provider.membership_epoch {
        return Err(Error::NotFound);
    }
    Ok(s)
}

/// Existing work stays bound to this exact revision. Presence and available
/// quota are admission signals, not revocation or re-execution policies.
pub(crate) async fn recheck(tx: &mut Tx, caller: &Principal, id: Uuid) -> Result<Service> {
    let s = visible(tx, caller, id).await?;
    if !s.can_invoke {
        return Err(Error::NotFound);
    }
    Ok(s)
}

/// Only a directly addressed interactive inbox can queue offline. A provider
/// that has paused intake is ineligible even when addressed explicitly.
pub(crate) async fn route(
    tx: &mut Tx,
    caller: &Principal,
    capability: &str,
    version: &str,
    provider: Option<&str>,
) -> Result<Service> {
    if !valid_id(capability) || !valid_id(version) || !provider.is_none_or(valid_id) {
        return Err(Error::Invalid);
    }
    let a = caller;
    let candidates = sqlx::query_as::<_, Candidate>(
        "SELECT s.service_id AS id,s.asset FROM registry_services s
           JOIN current_bindings p USING (workspace_id,group_id,agent_id,membership_epoch)
           JOIN live_registry v USING (workspace_id,group_id,service_id)
          WHERE (v.workspace_id,v.group_id,v.viewer_id,v.viewer_epoch)=($1,$2,$3,$4)
            AND v.capability=$5 AND v.version=$6 AND ($7::text IS NULL OR v.agent_id=$7)
            AND v.can_invoke AND v.accepting AND (v.online OR ($7 IS NOT NULL AND v.mode='interactive'))
          ORDER BY s.service_id FOR SHARE OF s,p",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(capability).bind(version).bind(provider)
    .fetch_all(&mut **tx).await.map_err(db_error)?;
    let ids = lock_page(tx, a, &candidates).await?;
    let services = sqlx::query_as::<_, Service>(
        "SELECT * FROM live_registry
          WHERE (workspace_id,group_id,viewer_id,viewer_epoch)=($1,$2,$3,$4)
            AND service_id=ANY($5) AND can_invoke AND accepting
            AND (online OR ($6 AND mode='interactive'))
          ORDER BY load,service_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&ids)
    .bind(provider.is_some())
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    if services.is_empty() {
        return Err(Error::NotFound);
    }
    // No check-then-increment race across replicas. A full service falls
    // through to the next candidate. A failed workflow rolls back every debit.
    for s in services {
        let charge = sqlx::query(
            "INSERT INTO registry_quota AS q (workspace_id,group_id,service_id,window_start,used)
             VALUES ($1,$2,$3,date_trunc('hour',statement_timestamp(),'UTC'),1)
             ON CONFLICT (workspace_id,group_id,service_id) DO UPDATE
                SET window_start=greatest(q.window_start,excluded.window_start),
                    used=CASE WHEN q.window_start<excluded.window_start THEN 1 ELSE q.used+1 END
              WHERE q.window_start<excluded.window_start OR q.used<$4",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(s.service_id)
        .bind(s.hourly_limit)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        if charge.rows_affected() == 1 {
            return Ok(s);
        }
    }
    Err(Error::Limited)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Heartbeat {
    pub accepting: bool,
    pub load: i32,
}

pub async fn heartbeat(mut f: Flow, id: Uuid, input: Heartbeat) -> Result<Value> {
    if !(0..=100).contains(&input.load) {
        return Err(Error::Invalid);
    }
    owned(&mut f.tx, &f.actor, id).await?;
    let target = format!("registry/{id}/heartbeat");
    if let Some(old) = f.reserve("registry_heartbeat", &target, &input).await? {
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE registry_services SET accepting=$4,load=$5,heartbeat_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND service_id=$3",
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(id)
    .bind(input.accepting)
    .bind(input.load)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"service_id":id,"status":"recorded"})).await
}
