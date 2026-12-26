//! Source control plane. A group binding and its exact audience are immutable;
//! replacement requires withdrawal. Receiving a manifest never approves bytes.

use crate::{
    db_error,
    flow::{Flow, valid_id},
};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Register {
    pub source_id: String,
    pub readers: Vec<String>,
    pub task_id: Option<String>,
    // Keep the digest of a pre-follow registration unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub follow_changes: bool,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Approval {
    pub preview_id: Uuid,
    pub manifest_digest: String,
    pub readers: Vec<String>,
    pub ttl_seconds: i32,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Search {
    pub query: String,
    pub source_id: Option<String>,
    pub task_id: Option<String>,
    pub limit: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expand {
    pub source_id: String,
    pub task_id: Option<String>,
}

fn readers(ids: &mut [String]) -> Result<()> {
    ids.sort();
    if !(1..=100).contains(&ids.len())
        || ids.iter().any(|s| !valid_id(s))
        || ids.windows(2).any(|pair| pair[0] == pair[1])
    {
        return Err(Error::Invalid);
    }
    Ok(())
}

/// The alias is provisioned by a different role. Neither the proxy nor a
/// client can elevate a local path or an unlisted Git repository into a source.
async fn owner(f: &mut Flow, source: &str) -> Result<String> {
    f.require_owner().await?;
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT mode FROM source_catalog
        WHERE workspace_id=$1 AND group_id=$2 AND source_id=$3 AND owner_id=$4 FOR SHARE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(source)
    .bind(&a.owner_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

async fn lock(f: &mut Flow, source: &str) -> Result<Uuid> {
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT binding_id FROM source_bindings WHERE workspace_id=$1 AND group_id=$2
           AND source_id=$3 AND withdrawn_at IS NULL
           AND NOT EXISTS (SELECT FROM source_withdrawals w WHERE w.binding_id=source_bindings.binding_id)
         FOR UPDATE",
    ).bind(&a.workspace_id).bind(&a.group_id).bind(source)
        .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)
}

pub async fn register(mut f: Flow, mut input: Register) -> Result<Value> {
    let mode = owner(&mut f, &input.source_id).await?;
    readers(&mut input.readers)?;
    if input.follow_changes && mode != "snapshot" {
        return Err(Error::Invalid);
    }
    if let Some(task) = input.task_id.as_deref() {
        f.require_task(task).await?;
    } else if mode == "summary" {
        return Err(Error::Invalid);
    }
    if let Some(old) = f.reserve("register_source", "sources", &input).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO source_bindings(workspace_id,group_id,source_id,task_id,follow_changes)
         VALUES ($1,$2,$3,$4,$5)
         ON CONFLICT DO NOTHING RETURNING binding_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&input.source_id)
    .bind(&input.task_id)
    .bind(input.follow_changes)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    let inserted=sqlx::query(
        "INSERT INTO source_readers(binding_id,agent_id,membership_epoch,mail_grant_id)
         SELECT b.binding_id,a.agent_id,a.membership_epoch,t.mail_grant_id
         FROM source_bindings b JOIN source_catalog c USING (workspace_id,group_id,source_id)
         JOIN current_bindings a USING (workspace_id,group_id)
         LEFT JOIN task_agents t ON (t.workspace_id,t.group_id,t.task_id,t.agent_id,t.membership_epoch)=
             (b.workspace_id,b.group_id,b.task_id,a.agent_id,a.membership_epoch)
         WHERE b.binding_id=$1 AND c.online AND a.agent_id=ANY(c.granted_agents)
           AND a.agent_id=ANY($2) AND (b.task_id IS NULL OR t.mail_grant_id IS NOT NULL)",
    ).bind(id).bind(&input.readers).execute(&mut *f.tx).await.map_err(db_error)?;
    if inserted.rows_affected() != input.readers.len() as u64 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"source_id":input.source_id,"binding_id":id}))
        .await
}

async fn stop_pending(f: &mut Flow, id: Uuid, run: Option<Uuid>) -> Result<u64> {
    let result = sqlx::query(
        "UPDATE source_runs r SET cancelled_at=clock_timestamp() FROM source_progress p
         WHERE r.run_id=p.run_id AND p.binding_id=$1 AND ($2::uuid IS NULL OR r.run_id=$2)
           AND p.state IN ('queued','uploading','staged','indexing') AND r.cancelled_at IS NULL",
    )
    .bind(id)
    .bind(run)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    Ok(result.rows_affected())
}

pub async fn preview(mut f: Flow, source: &str, sync: bool) -> Result<Value> {
    owner(&mut f, source).await?;
    let (operation, target) = if sync {
        ("sync_source", format!("sources/{source}/sync"))
    } else {
        ("preview_source", "sources/preview".to_owned())
    };
    if let Some(old) = f.reserve(operation, &target, &source).await? {
        return f.finish(old).await;
    }
    let binding = lock(&mut f, source).await?;
    // Only the newest preview may be approved. Retain a valid previous
    // publication while building its replacement.
    stop_pending(&mut f, binding, None).await?;
    let id: Uuid = sqlx::query_scalar(
        "WITH advanced AS (
            UPDATE source_bindings SET generation=generation+1 WHERE binding_id=$1
            RETURNING binding_id,generation,published)
         INSERT INTO source_previews(binding_id,generation,policy_rev,previous_run)
            SELECT binding_id,generation,$2,published FROM advanced RETURNING preview_id",
    )
    .bind(binding)
    .bind(f.policy_rev)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"preview_id":id})).await
}

pub async fn inspect(mut f: Flow, source: &str, preview: Uuid) -> Result<Value> {
    owner(&mut f, source).await?;
    let binding = lock(&mut f, source).await?;
    let summary=sqlx::query_scalar(
        "SELECT jsonb_build_object('preview_id',p.preview_id,'policy_rev',p.policy_rev,
            'source_revision',p.source_revision,'manifest_digest',p.manifest_digest,
            'selected',coalesce(p.selected,'[]'),'state',CASE
              WHEN EXISTS (SELECT FROM source_runs r WHERE r.preview_id=p.preview_id) THEN 'approved'
              WHEN NOT EXISTS (SELECT FROM current_previews c WHERE c.preview_id=p.preview_id) THEN 'stale'
              WHEN p.selected IS NOT NULL THEN 'ready'
              WHEN p.lease_until>clock_timestamp() THEN 'leased' ELSE 'queued' END,
            'readers',ARRAY(SELECT agent_id FROM source_readers WHERE binding_id=$1 ORDER BY agent_id))
         FROM source_previews p WHERE p.binding_id=$1 AND p.preview_id=$2",
    ).bind(binding).bind(preview).fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    f.finish(summary).await
}

pub async fn approve(mut f: Flow, source: &str, mut input: Approval) -> Result<Value> {
    owner(&mut f, source).await?;
    readers(&mut input.readers)?;
    if !(1..=86400).contains(&input.ttl_seconds) {
        return Err(Error::Invalid);
    }
    let binding = lock(&mut f, source).await?;
    if let Some(old) = f
        .reserve(
            "approve_source",
            &format!("sources/{source}/approvals"),
            &input,
        )
        .await?
    {
        return f.finish(old).await;
    }
    let run:Uuid=sqlx::query_scalar(
        "INSERT INTO source_runs(preview_id,approved_by,expires_at)
         SELECT p.preview_id,$5,clock_timestamp()+$6::int*interval '1 second'
           FROM current_previews p WHERE p.binding_id=$1 AND p.preview_id=$2
            AND p.manifest_digest=$3 AND p.created_at>now()-interval '1 hour'
            AND ARRAY(SELECT agent_id FROM source_readers WHERE binding_id=$1 ORDER BY agent_id COLLATE \"C\")=$4
            AND NOT EXISTS (SELECT FROM published_versions v WHERE
              (v.workspace_id,v.group_id,v.source_id,v.version)=(p.workspace_id,p.group_id,p.source_id,p.source_revision))
         ON CONFLICT DO NOTHING RETURNING run_id",
    ).bind(binding).bind(input.preview_id).bind(&input.manifest_digest).bind(&input.readers)
        .bind(&f.actor.owner_id).bind(input.ttl_seconds)
        .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::Stale)?;
    f.finish(json!({"source_id":source,"run_id":run})).await
}

pub async fn progress(mut f: Flow, source: &str, run: Uuid) -> Result<Value> {
    owner(&mut f, source).await?;
    let binding = lock(&mut f, source).await?;
    let row = sqlx::query_scalar(
        "SELECT to_jsonb(p)-'binding_id' FROM source_progress p
        WHERE binding_id=$1 AND run_id=$2",
    )
    .bind(binding)
    .bind(run)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    f.finish(row).await
}

pub async fn cancel(mut f: Flow, source: &str, run: Uuid) -> Result<Value> {
    owner(&mut f, source).await?;
    let binding = lock(&mut f, source).await?;
    if let Some(old) = f
        .reserve(
            "cancel_run",
            &format!("sources/{source}/runs/{run}/cancel"),
            &run,
        )
        .await?
    {
        return f.finish(old).await;
    }
    if stop_pending(&mut f, binding, Some(run)).await? != 1 {
        return Err(Error::Conflict);
    }
    f.finish(json!({"run_id":run,"state":"cancelled"})).await
}

pub async fn withdraw(mut f: Flow, source: &str) -> Result<Value> {
    owner(&mut f, source).await?;
    if let Some(old) = f
        .reserve("withdraw_source", &format!("sources/{source}"), &source)
        .await?
    {
        return f.finish(old).await;
    }
    let binding = lock(&mut f, source).await?;
    stop_pending(&mut f, binding, None).await?;
    sqlx::query("WITH stopped AS (
        UPDATE source_bindings SET withdrawn_at=clock_timestamp() WHERE binding_id=$1 RETURNING binding_id)
        INSERT INTO source_withdrawals(binding_id,request_id) SELECT binding_id,$2 FROM stopped")
        .bind(binding).bind(f.request_id).execute(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"source_id":source,"binding_id":binding,"state":"withdrawn"}))
        .await
}

pub async fn sources(mut f: Flow) -> Result<Value> {
    let a = &f.actor;
    let rows:Vec<Value>=sqlx::query_scalar(
        "SELECT jsonb_build_object('source_id',b.source_id,'binding_id',b.binding_id,'mode',c.mode,
            'version',v.version,'available',v.version IS NOT NULL)
           || CASE WHEN b.follow_changes AND c.owner_id=$5 THEN jsonb_strip_nulls(jsonb_build_object(
                 'follow_changes',true,'pending_preview',(SELECT p.preview_id FROM current_previews p
                     WHERE p.binding_id=b.binding_id AND p.selected IS NOT NULL
                       AND p.created_at>clock_timestamp()-interval '1 hour'
                       AND NOT EXISTS (SELECT FROM source_runs r WHERE r.preview_id=p.preview_id))))
              ELSE '{}'::jsonb END
         FROM source_bindings b JOIN source_catalog c USING (workspace_id,group_id,source_id)
         LEFT JOIN LATERAL (SELECT version FROM readable_assets r
           WHERE r.binding_id=b.binding_id AND r.agent_id=$3 AND r.membership_epoch=$4 LIMIT 1) v ON true
         WHERE b.workspace_id=$1 AND b.group_id=$2 AND b.withdrawn_at IS NULL
           AND NOT EXISTS (SELECT FROM source_withdrawals w WHERE w.binding_id=b.binding_id)
           AND (c.owner_id=$5 OR EXISTS (SELECT FROM source_audience a
              WHERE a.binding_id=b.binding_id AND a.agent_id=$3 AND a.membership_epoch=$4))
         ORDER BY b.source_id LIMIT 100",
    ).bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch).bind(&a.owner_id)
        .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"sources":rows})).await
}

/// Search is an untrusted source of candidates, even in the local backend.
/// Serialize the final check with source switches and ACL changes. Use a new
/// READ COMMITTED statement after any lock wait; do not pass text back to SQL.
async fn verify_read(f: &mut Flow, rows: &[Value], task: Option<&str>) -> Result<()> {
    if rows.is_empty() {
        return Ok(());
    }
    let mut sources = Vec::new();
    let mut pins = Vec::with_capacity(rows.len());
    for row in rows {
        let source = row["source_id"].as_str().ok_or(Error::Unavailable)?;
        sources.push(source);
        pins.push(
            json!({"source_id":source,"asset_id":row["asset_id"],"version":row["version"],
                         "digest":row["digest"]}),
        );
    }
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM source_catalog c JOIN source_bindings b USING (workspace_id,group_id,source_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND b.withdrawn_at IS NULL
            AND (c.source_id=ANY($3::text[]) OR 'library'=ANY($3::text[]))
          ORDER BY c.source_id,b.binding_id FOR SHARE OF c,b",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&sources)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM visible_assets v
          JOIN jsonb_to_recordset($5) AS p(source_id text,asset_id text,version text,digest text)
            USING (source_id,asset_id,version,digest)
         WHERE v.workspace_id=$1 AND v.group_id=$2 AND v.agent_id=$3 AND v.membership_epoch=$4
           AND (v.task_id IS NULL OR v.task_id=$6)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(sqlx::types::Json(pins))
    .bind(task)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if count != rows.len() as i64 {
        return Err(Error::NotFound);
    }
    Ok(())
}

/// Search and expand read only the currently authorized projection. There is
/// no provider-side query, permissive "latest" lookup or client-supplied SQL.
pub async fn search(mut f: Flow, input: Search) -> Result<Value> {
    let limit = input.limit.unwrap_or(20);
    if !(1..=50).contains(&limit)
        || input.query.trim().is_empty()
        || input.query.len() > 256
        || input.query.contains('\0')
        || input.source_id.as_deref().is_some_and(|id| !valid_id(id))
    {
        return Err(Error::Invalid);
    }
    if let Some(task) = input.task_id.as_deref() {
        f.require_task(task).await?;
    }
    let a = &f.actor;
    let rows:Vec<Value>=sqlx::query_scalar(
        "SELECT jsonb_build_object('source_id',source_id,'asset_id',asset_id,'version',version,
            'kind',kind,'digest',digest,'locator',locator,
            'snippet',substr(body,greatest(1,strpos(lower(body),lower($5))-60),300))
         FROM visible_assets WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND ($6::text IS NULL OR source_id=$6) AND (task_id IS NULL OR task_id=$7)
            AND (strpos(lower(body),lower($5))>0 OR strpos(lower(asset_id),lower($5))>0)
         ORDER BY source_id,asset_id,version LIMIT $8",
    ).bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .bind(input.query.trim()).bind(&input.source_id).bind(&input.task_id).bind(limit)
        .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    let degraded = unavailable(&mut f).await?;
    verify_read(&mut f, &rows, input.task_id.as_deref()).await?;
    f.finish(json!({"hits":rows,"degraded":degraded})).await
}

pub async fn expand(mut f: Flow, asset: &str, version: &str, input: Expand) -> Result<Value> {
    if let Some(task) = input.task_id.as_deref() {
        f.require_task(task).await?;
    }
    let a = &f.actor;
    let result = sqlx::query_scalar(
        "SELECT jsonb_build_object('source_id',source_id,'asset_id',asset_id,'version',version,
            'kind',kind,'digest',digest,'locator',locator,'body',body)
         FROM visible_assets WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
            AND membership_epoch=$4 AND source_id=$5 AND asset_id=$6 AND version=$7
            AND (task_id IS NULL OR task_id=$8)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(input.source_id)
    .bind(asset)
    .bind(version)
    .bind(&input.task_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    verify_read(
        &mut f,
        std::slice::from_ref(&result),
        input.task_id.as_deref(),
    )
    .await?;
    f.finish(result).await
}

async fn unavailable(f: &mut Flow) -> Result<bool> {
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT FROM source_bindings b JOIN source_catalog c
           USING (workspace_id,group_id,source_id) JOIN source_readers a USING (binding_id)
           WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
             AND b.withdrawn_at IS NULL AND c.mode='snapshot'
             AND a.agent_id=ANY(c.granted_agents) AND NOT c.online
             AND NOT EXISTS (SELECT FROM source_reader_revocations d
                 WHERE (d.binding_id,d.agent_id)=(a.binding_id,a.agent_id)))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)
}

pub async fn bootstrap(mut f: Flow, task_id: &str) -> Result<Value> {
    let task = crate::tasks::summary(&mut f, task_id).await?;
    let a = &f.actor;
    let (pending, unread, cursor) = sqlx::query_as::<_, (i64, i64, Option<Uuid>)>(
        "SELECT count(*) FILTER(WHERE state NOT IN ('done','declined')),
                count(*) FILTER(WHERE state IN ('queued','received')),
                (SELECT event_id FROM permitted_events WHERE workspace_id=$1 AND group_id=$2
                    AND agent_id=$3 AND membership_epoch=$4 ORDER BY position DESC LIMIT 1)
           FROM permitted_deliveries WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                AND membership_epoch=$4 AND task_id=$5",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task_id)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let cards: Vec<Value> = sqlx::query_scalar(
        "SELECT DISTINCT ON (context_id)
           jsonb_build_object('id',context_id,'version',version,'card',card)
           FROM readable_contexts WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
           AND membership_epoch=$4 AND task_id=$5 ORDER BY context_id,version DESC LIMIT 50",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task_id)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let skills = crate::library::skills(&mut f, task_id).await?;
    let available = !unavailable(&mut f).await?;
    let result = json!({"task_id":task_id,"task":task,"cards":cards,"skills":skills,"pending":pending,
        "unread":unread,"view_id":f.actor.view_id,"event_cursor":cursor,"policy_rev":f.policy_rev,
        "knowledge_available":available});
    f.finish(result).await
}
