use super::{Letter, letters, page_size};
use crate::{
    db_error,
    flow::{Flow, valid_id},
};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InboxQuery {
    task_id: Option<String>,
    after: Option<Uuid>,
    pending: Option<bool>,
    limit: Option<u8>,
    #[serde(default)]
    pub wait_ms: u16,
}

impl InboxQuery {
    fn legacy(&self) -> bool {
        self.task_id.is_none()
            && self.pending.is_none()
            && self.limit.is_none()
            && self.wait_ms == 0
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Offset {
    view_id: Uuid,
    next_cursor: Uuid,
}

/// A view is shared across this binding's devices. Positions and issued
/// page proofs are not. The hash is a namespace, never an access token.
async fn view_id(f: &mut Flow, task: Option<&str>, pending: bool) -> Result<Uuid> {
    let grants = if let Some(task) = task {
        if !valid_id(task) {
            return Err(Error::Invalid);
        }
        f.require_task(task).await?.as_bytes().to_vec()
    } else {
        // Replacing a task grant must also invalidate a global page even
        // when the last row of that page is an unrestricted direct letter.
        let a = &f.actor;
        sqlx::query_scalar::<_, Vec<u8>>(
            "SELECT sha256(convert_to(coalesce(jsonb_agg(
                 jsonb_build_array(task_id,mail_grant_id) ORDER BY task_id)::text,'[]'),'UTF8'))
               FROM task_agents WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                 AND membership_epoch=$4 AND mail_grant_id IS NOT NULL",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?
    };
    let scope = (
        "inbox-v1",
        f.actor.view_id,
        f.policy_rev,
        task,
        pending,
        grants,
    );
    let mut hash = Sha256::digest(serde_json::to_vec(&scope).map_err(|_| Error::Unavailable)?);
    // RFC 9562 UUIDv8: application-specific digest, standard version/variant.
    hash[6] = (hash[6] & 0x0f) | 0x80;
    hash[8] = (hash[8] & 0x3f) | 0x80;
    Uuid::from_slice(&hash[..16]).map_err(|_| Error::Unavailable)
}

async fn position(f: &mut Flow, view: Uuid) -> Result<i64> {
    let a = &f.actor;
    Ok(sqlx::query_scalar(
        "SELECT position FROM device_offsets
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND device_id=$5 AND view_id=$6",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&f.device_id)
    .bind(view)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .unwrap_or(0))
}

/// An old D03 cursor is only a read anchor in the global history. It is
/// never sufficient proof of a contiguous fetch by the requesting device.
async fn legacy_anchor(f: &mut Flow, id: Uuid) -> Result<i64> {
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT seq FROM permitted_deliveries
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND delivery_id=$5 AND state NOT IN ('expired','revoked')",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::BadCursor)
}

#[derive(FromRow)]
struct Proof {
    task_id: Option<String>,
    start_seq: i64,
    end_seq: i64,
    delivery_ids: Vec<Uuid>,
}

async fn proof(f: &mut Flow, view: Uuid, cursor: Uuid, pending: bool) -> Result<Option<Proof>> {
    let a = &f.actor;
    sqlx::query_as(
        "SELECT task_id,start_seq,end_seq,delivery_ids FROM inbox_pages
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND device_id=$5 AND view_id=$6 AND pending=$7 AND expires_at>clock_timestamp()
            AND cursor_id=$8",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&f.device_id)
    .bind(view)
    .bind(pending)
    .bind(cursor)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)
}

/// An interior reference may have been withdrawn or become readable again
/// without changing the task grant or the last letter. A saved page must
/// still represent the entire authorized interval, not just its high mark.
async fn check_page(f: &mut Flow, page: &Proof, pending: bool) -> Result<i64> {
    let a = &f.actor;
    // In a pending view, closing an already listed letter on another
    // window is harmless. Loss of authorization is not.
    let current = sqlx::query_scalar::<_, Uuid>(
        "SELECT delivery_id FROM permitted_deliveries
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND seq>$5 AND seq<=$6 AND ($7::text IS NULL OR task_id=$7)
            AND state NOT IN ('expired','revoked')
            AND (NOT $8 OR state IN ('queued','received','read') OR delivery_id=ANY($9))
          ORDER BY seq LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(page.start_seq)
    .bind(page.end_seq)
    .bind(&page.task_id)
    .bind(pending)
    .bind(&page.delivery_ids)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if current != page.delivery_ids {
        return Err(Error::BadCursor);
    }
    Ok(page.end_seq)
}

async fn issue(
    f: &mut Flow,
    view: Uuid,
    query: &InboxQuery,
    start: i64,
    rows: &[Letter],
) -> Result<Uuid> {
    let end = rows.last().and_then(|m| m.seq).ok_or(Error::Unavailable)?;
    let ids: Vec<_> = rows
        .iter()
        .map(|m| m.delivery_id.ok_or(Error::Unavailable))
        .collect::<Result<_>>()?;
    let a = &f.actor;
    // Short-lived pagination metadata only. Repeated fetches of the same
    // interval reuse one token, including across a proxy restart.
    sqlx::query(
        "DELETE FROM inbox_pages
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4 AND device_id=$5
            AND (expires_at<=statement_timestamp() OR cursor_id IN (
                SELECT cursor_id FROM inbox_pages
                 WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                   AND device_id=$5 ORDER BY expires_at DESC OFFSET 511))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&f.device_id)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    let created = sqlx::query_scalar(
        "INSERT INTO inbox_pages
             (workspace_id,group_id,agent_id,membership_epoch,device_id,view_id,
              task_id,pending,start_seq,end_seq,delivery_ids)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)
         ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch,device_id,view_id,start_seq,end_seq,delivery_ids)
         DO NOTHING RETURNING cursor_id",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&f.device_id).bind(view).bind(&query.task_id).bind(query.pending.unwrap_or(false))
    .bind(start).bind(end).bind(&ids)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?;
    if let Some(token) = created {
        return Ok(token);
    }
    // A separate READ COMMITTED statement can see a concurrent winner.
    sqlx::query_scalar(
        "SELECT cursor_id FROM inbox_pages
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND device_id=$5 AND view_id=$6 AND start_seq=$7 AND end_seq=$8
            AND delivery_ids=$9 AND expires_at>clock_timestamp()",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&f.device_id)
    .bind(view)
    .bind(start)
    .bind(end)
    .bind(&ids)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)
}

pub async fn inbox(mut f: Flow, query: &InboxQuery) -> Result<Value> {
    let size = page_size(query.limit)?;
    if query.wait_ms > 3000 {
        return Err(Error::Invalid);
    }
    let task = query.task_id.as_deref();
    let pending = query.pending.unwrap_or(false);
    let view = view_id(&mut f, task, pending).await?;
    let saved = if pending {
        0
    } else {
        position(&mut f, view).await?
    };
    let start = if let Some(cursor) = query.after {
        match proof(&mut f, view, cursor, pending).await? {
            Some(p) => check_page(&mut f, &p, pending).await?,
            None if query.legacy() => legacy_anchor(&mut f, cursor).await?,
            None => return Err(Error::BadCursor),
        }
    } else {
        saved
    };
    let a = &f.actor;
    let mut rows = sqlx::query_as::<_, Letter>(
        "SELECT d.delivery_id,d.seq,d.state,d.message_id,d.thread_id,m.from_agent_id,
                m.to_agent_id,d.task_id,m.kind,m.body,m.reply_to,m.asset_refs,m.context_refs
           FROM permitted_deliveries d JOIN messages m USING (workspace_id,group_id,thread_id,message_id)
          WHERE d.workspace_id=$1 AND d.group_id=$2 AND d.agent_id=$3 AND d.membership_epoch=$4
            AND d.seq>$5 AND ($6::text IS NULL OR d.task_id=$6)
            AND d.state NOT IN ('expired','revoked')
            AND (NOT $7 OR d.state IN ('queued','received','read'))
          ORDER BY d.seq LIMIT $8",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(start).bind(task).bind(pending).bind(size as i64 + 1)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    let more = rows.len() > size;
    rows.truncate(size);
    let mut next = None;
    let mut offset = None;
    if let Some(last) = rows.last()
        && (more || !pending)
    {
        let token = issue(&mut f, view, query, start, &rows).await?;
        if more {
            next = if query.legacy() {
                last.delivery_id
            } else {
                Some(token)
            };
        }
        if !pending {
            offset = Some(token);
        }
    }
    let deliveries = letters(&mut f, rows).await?;
    f.finish(json!({"view_id":view,"position":saved,"next_cursor":next,
                    "offset_cursor":offset,"deliveries":deliveries}))
        .await
}

pub async fn offset(mut f: Flow, input: Offset) -> Result<Value> {
    let view = input.view_id;
    let p = proof(&mut f, view, input.next_cursor, false)
        .await?
        .ok_or(Error::BadCursor)?;
    let task = p.task_id.as_deref();
    if view_id(&mut f, task, false).await? != view {
        return Err(Error::BadCursor);
    }
    check_page(&mut f, &p, false).await?;
    let intent = (&input, f.device_id.clone());
    if let Some(old) = f.reserve("inbox_offset", "inbox/offset", &intent).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    sqlx::query(
        "INSERT INTO device_offsets (workspace_id,group_id,agent_id,membership_epoch,device_id,view_id)
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&f.device_id).bind(view)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    // This predicate is rechecked under the row lock. Overlapping windows
    // can confirm an older prefix but never skip or rewind the durable head.
    let saved: i64 = sqlx::query_scalar(
        "UPDATE device_offsets SET position=greatest(position,$8)
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND device_id=$5 AND view_id=$6 AND position >= $7 RETURNING position",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&f.device_id)
    .bind(view)
    .bind(p.start_seq)
    .bind(p.end_seq)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    f.finish(json!({"view_id":view,"position":saved})).await
}
