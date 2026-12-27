use super::{Candidate, Flow, db_error, lock_page, lock_pins, visible};
use ant_application::{AssetRef, Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccessRequest {
    permission: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AccessFilter {
    status: Option<String>,
    after: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    action: Action,
}

#[derive(Deserialize, Serialize, Copy, Clone)]
#[serde(rename_all = "snake_case")]
enum Action {
    Approve,
    Deny,
    Revoke,
}

pub async fn ask(mut f: Flow, id: Uuid, input: AccessRequest) -> Result<Value> {
    if !matches!(input.permission.as_str(), "read" | "invoke") {
        return Err(Error::Invalid);
    }
    // An opaque UUID is not a way to discover a private entry.
    let service = visible(&mut f.tx, &f.actor, id).await?;
    if service.agent_id == f.actor.agent_id {
        return Err(Error::NotFound);
    }
    let target = format!("registry/{id}/access");
    if let Some(old) = f
        .reserve("request_registry_access", &target, &input)
        .await?
    {
        sqlx::query(
            "SELECT FROM registry_access WHERE workspace_id=$1 AND group_id=$2
               AND requester_id=$3 AND requester_epoch=$4 AND service_id=$5
               AND request_id::text=$6 AND status IN ('pending','approved')",
        )
        .bind(&f.actor.workspace_id)
        .bind(&f.actor.group_id)
        .bind(&f.actor.agent_id)
        .bind(f.actor.membership_epoch)
        .bind(id)
        .bind(old["request_id"].as_str())
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    let a = &f.actor;
    let request: Uuid = sqlx::query_scalar(
        "INSERT INTO registry_access
            (workspace_id,group_id,service_id,requester_id,requester_epoch,permission)
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING RETURNING request_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(input.permission)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    f.finish(json!({"status":"pending","request_id":request}))
        .await
}

// This is the provider's queue, not a group-wide list of requesters.
pub async fn requests(mut f: Flow, q: AccessFilter) -> Result<Value> {
    let status = q.status.as_deref().unwrap_or("pending");
    if !matches!(status, "pending" | "approved") {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let rows = sqlx::query_as::<_, Candidate>(
        "SELECT r.request_id AS id,s.asset FROM registry_access r
           JOIN registry_services s USING (workspace_id,group_id,service_id)
           JOIN live_registry v USING (workspace_id,group_id,service_id)
          WHERE (v.workspace_id,v.group_id,v.agent_id,v.membership_epoch)=($1,$2,$3,$4)
            AND (v.viewer_id,v.viewer_epoch)=(r.requester_id,r.requester_epoch)
            AND r.status=$5 AND ($6::uuid IS NULL OR r.request_id>$6)
          ORDER BY r.request_id LIMIT 51 FOR SHARE OF s",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(status)
    .bind(q.after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let ids = lock_page(&mut f.tx, a, &rows).await?;
    let mut items: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'request_id',r.request_id,'service_id',r.service_id,'requester_id',r.requester_id,
            'requester_epoch',r.requester_epoch,'permission',r.permission,'status',r.status)
           FROM registry_access r JOIN live_registry v USING (workspace_id,group_id,service_id)
          WHERE (v.workspace_id,v.group_id,v.agent_id,v.membership_epoch)=($1,$2,$3,$4)
            AND (v.viewer_id,v.viewer_epoch)=(r.requester_id,r.requester_epoch)
            AND r.status=$5 AND r.request_id=ANY($6) ORDER BY r.request_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(status)
    .bind(&ids)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = (items.len() > 50).then(|| items[49]["request_id"].clone());
    items.truncate(50);
    f.finish(json!({"requests":items,"next_cursor":next})).await
}

#[derive(FromRow)]
struct Grant {
    service_id: Uuid,
    requester_id: String,
    requester_epoch: i64,
    status: String,
    #[sqlx(json(nullable))]
    asset: Option<AssetRef>,
}

pub async fn decide(mut f: Flow, id: Uuid, input: Decision) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    // All grant decisions acquire the same service lock as withdrawal.
    // The requested permission, recipient and epoch are immutable.
    let grant = sqlx::query_as::<_, Grant>(
        "SELECT r.service_id,r.requester_id,r.requester_epoch,r.status,s.asset
           FROM registry_services s JOIN registry_access r USING (workspace_id,group_id,service_id)
           JOIN current_bindings m ON (m.workspace_id,m.group_id,m.agent_id,m.membership_epoch)
              = (r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
          WHERE (s.workspace_id,s.group_id,s.agent_id,s.membership_epoch)=($1,$2,$3,$4)
            AND r.request_id=$5 AND s.withdrawn_at IS NULL
          FOR UPDATE OF s,r FOR SHARE OF m",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let (from, to) = match input.action {
        Action::Approve => {
            if let Some(pin) = &grant.asset {
                lock_pins(&mut f.tx, a, &[pin]).await?;
            }
            // Check discoverability and both MEMDB grants after any lock wait.
            sqlx::query(
                "SELECT FROM live_registry
                  WHERE (workspace_id,group_id,service_id,viewer_id,viewer_epoch)=($1,$2,$3,$4,$5)",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(grant.service_id)
            .bind(&grant.requester_id)
            .bind(grant.requester_epoch)
            .fetch_optional(&mut *f.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
            ("pending", "approved")
        }
        Action::Deny => ("pending", "denied"),
        Action::Revoke => ("approved", "revoked"),
    };
    let target = format!("registry/access/{id}");
    if let Some(old) = f.reserve("decide_registry_access", &target, &input).await? {
        if grant.status != to {
            return Err(Error::NotFound);
        }
        return f.finish(old).await;
    }
    if grant.status != from {
        return Err(Error::Conflict);
    }
    sqlx::query(
        "UPDATE registry_access SET status=$4 WHERE workspace_id=$1 AND group_id=$2 AND request_id=$3",
    )
    .bind(&f.actor.workspace_id).bind(&f.actor.group_id).bind(id).bind(to)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"status":to,"request_id":id})).await
}
