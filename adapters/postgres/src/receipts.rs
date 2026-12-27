//! The inbox, delivery state and processing rights have separate lifetimes.
//! An authorized thread member is not necessarily a reader of every message.

mod automation;
mod views;

pub use automation::{Empty, Processing, Ticket, lease, process, question, stop};
pub use views::{InboxQuery, Offset, inbox, offset};

use crate::{db_error, flow::Flow};
use ant_application::{DeliveryState, Error, MAX_RECIPIENTS, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow, Serialize)]
struct Letter {
    // No recipient identifiers or state on the author's side of a thread.
    #[serde(skip_serializing_if = "Option::is_none")]
    delivery_id: Option<Uuid>,
    #[serde(skip_serializing_if = "Option::is_none")]
    seq: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<String>,
    message_id: Uuid,
    thread_id: Uuid,
    from_agent_id: String,
    #[serde(skip)]
    to_agent_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    task_id: Option<String>,
    #[serde(rename = "type")]
    kind: String,
    body: String,
    reply_to: Option<Uuid>,
    asset_refs: Value,
    context_refs: Value,
}

/// Even the ID of a parent may have gone out of scope after a private
/// branch, task change or source withdrawal. Check all parents in one read.
async fn letters(f: &mut Flow, rows: Vec<Letter>) -> Result<Vec<Value>> {
    let a = &f.actor;
    let parents: Vec<_> = rows.iter().filter_map(|m| m.reply_to).collect();
    let visible = if parents.is_empty() {
        Vec::new()
    } else {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT message_id FROM permitted_deliveries
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND message_id=ANY($5) AND state NOT IN ('expired','revoked')
             UNION
             SELECT message_id FROM permitted_mail_authors
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND message_id=ANY($5)",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(&parents)
        .fetch_all(&mut *f.tx)
        .await
        .map_err(db_error)?
    };
    rows.into_iter()
        .map(|mut m| {
            m.reply_to = m.reply_to.filter(|id| visible.contains(id));
            let mut wire = serde_json::to_value(&m).map_err(|_| Error::Unavailable)?;
            wire["target"] = match (&m.to_agent_id, &m.task_id) {
                (Some(id), _) => json!({"kind":"agent","id":id}),
                (_, Some(id)) => json!({"kind":"task","id":id}),
                _ => json!({"kind":"group","id":a.group_id}),
            };
            Ok(wire)
        })
        .collect()
}

fn page_size(limit: Option<u8>) -> Result<usize> {
    match limit.unwrap_or(50) {
        n @ 1..=50 => Ok(usize::from(n)),
        _ => Err(Error::Invalid),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ThreadPage {
    after: Option<Uuid>,
    limit: Option<u8>,
}

pub async fn thread_messages(mut f: Flow, id: Uuid, page: ThreadPage) -> Result<Value> {
    let size = page_size(page.limit)?;
    let a = &f.actor;
    // Include the anchor in the authorized result, then verify and discard
    // it. A guessed ID on an invisible branch cannot select a page.
    let mut rows = sqlx::query_as::<_, Letter>(
        "SELECT d.delivery_id,d.seq,d.state,m.message_id,m.thread_id,m.from_agent_id,
                m.to_agent_id,t.task_id,m.kind,m.body,m.reply_to,m.asset_refs,m.context_refs
           FROM messages m JOIN threads t USING (workspace_id,group_id,thread_id)
           LEFT JOIN permitted_deliveries d
             ON (d.workspace_id,d.group_id,d.message_id,d.agent_id,d.membership_epoch)
              = (m.workspace_id,m.group_id,m.message_id,$3,$4)
            AND d.state NOT IN ('expired','revoked')
          WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.thread_id=$5
            AND (d.delivery_id IS NOT NULL OR
                 (m.from_agent_id=$3 AND m.from_epoch=$4 AND EXISTS (
                    SELECT FROM permitted_mail_authors p
                     WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.agent_id=$3
                       AND p.membership_epoch=$4 AND p.message_id=m.message_id)))
            AND ($6::uuid IS NULL OR (m.created_at,m.message_id) >= (
                 SELECT created_at,message_id FROM messages
                  WHERE workspace_id=$1 AND group_id=$2 AND thread_id=$5 AND message_id=$6))
          ORDER BY m.created_at,m.message_id LIMIT $7",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(page.after)
    .bind(size as i64 + 2)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if let Some(after) = page.after {
        if rows.first().map(|m| m.message_id) != Some(after) {
            return Err(Error::BadCursor);
        }
        rows.remove(0);
    } else if rows.is_empty() {
        return Err(Error::NotFound);
    }
    let next = (rows.len() > size).then(|| rows[size - 1].message_id);
    rows.truncate(size);
    let messages = letters(&mut f, rows).await?;
    f.finish(json!({"thread_id":id,"messages":messages,"next_cursor":next}))
        .await
}

/// An author sees the surviving recipient set. Other recipients see only
/// their own delivery, never a group membership list or another inbox seq.
pub async fn message_receipts(mut f: Flow, id: Uuid) -> Result<Value> {
    let a = &f.actor;
    // Bound the join to this message's authorized deliveries first. On a
    // fresh group PG can otherwise repeat the expanded thread/asset checks
    // for every binding. Both checks still use the same statement snapshot.
    let receipts = sqlx::query_scalar::<_, Value>(
        "WITH visible AS MATERIALIZED (
             SELECT workspace_id,group_id,agent_id,membership_epoch,delivery_id,state
               FROM permitted_deliveries
              WHERE workspace_id=$1 AND group_id=$2 AND message_id=$5
                AND state NOT IN ('expired','revoked')
                AND ((agent_id=$3 AND membership_epoch=$4) OR EXISTS (
                     SELECT FROM permitted_mail_authors p
                      WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.agent_id=$3
                        AND p.membership_epoch=$4 AND p.message_id=$5))
         )
         SELECT jsonb_build_object('delivery_id',d.delivery_id,'agent_id',d.agent_id,
                 'state',d.state,'received_at',floor(extract(epoch FROM r.received_at))::bigint,
                 'read_at',floor(extract(epoch FROM r.read_at))::bigint,
                 'closed_at',floor(extract(epoch FROM r.closed_at))::bigint)
           FROM visible d
           JOIN deliveries r USING (delivery_id)
           JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                                   = (d.workspace_id,d.group_id,d.agent_id,d.membership_epoch)
          ORDER BY d.agent_id LIMIT $6",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(MAX_RECIPIENTS as i64 + 1)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if receipts.is_empty() {
        return Err(Error::NotFound);
    }
    if receipts.len() > MAX_RECIPIENTS {
        return Err(Error::Unavailable);
    }
    f.finish(json!({"message_id":id,"receipts":receipts})).await
}

#[derive(FromRow)]
struct LockedDelivery {
    message_id: Uuid,
    thread_id: Uuid,
    state: String,
}

/// Serialize competing windows on the raw delivery, not on a projection of
/// it. The latter is used only to prove *current* authorization, on replay too.
async fn lock_delivery(f: &mut Flow, id: Uuid) -> Result<LockedDelivery> {
    let a = &f.actor;
    sqlx::query_as(
        "SELECT d.message_id,d.thread_id,d.state FROM deliveries d
          WHERE d.workspace_id=$1 AND d.group_id=$2 AND d.agent_id=$3 AND d.membership_epoch=$4
            AND d.delivery_id=$5 AND d.state NOT IN ('expired','revoked')
            AND EXISTS (SELECT FROM permitted_deliveries p
                         WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.agent_id=$3
                           AND p.membership_epoch=$4 AND p.delivery_id=$5)
          FOR UPDATE OF d",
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

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    state: String,
}

fn state(name: &str) -> Option<DeliveryState> {
    use DeliveryState::*;
    match name {
        "queued" => Some(Queued),
        "received" => Some(Received),
        "read" => Some(Read),
        "done" => Some(Done),
        "declined" => Some(Declined),
        _ => None,
    }
}

pub async fn receipt(mut f: Flow, id: Uuid, input: Receipt) -> Result<Value> {
    let requested = state(&input.state)
        .filter(|s| *s != DeliveryState::Queued)
        .ok_or(Error::Invalid)?;
    let delivery = lock_delivery(&mut f, id).await?;
    let target = format!("deliveries/{id}/receipts");
    if let Some(old) = f.reserve("delivery_receipt", &target, &input).await? {
        return f.finish(old).await;
    }
    let before = state(&delivery.state).ok_or(Error::Unavailable)?;
    let after = before.advance(requested).ok_or(Error::Conflict)?;
    let result = if after == before {
        delivery.state
    } else {
        let a = &f.actor;
        sqlx::query_scalar::<_, String>(
            "UPDATE deliveries SET state=$6,
                received_at=CASE WHEN $6='received' THEN statement_timestamp() ELSE received_at END,
                read_at=CASE WHEN $6='read' THEN statement_timestamp() ELSE read_at END,
                closed_at=CASE WHEN $6 IN ('done','declined') THEN statement_timestamp() ELSE closed_at END
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND delivery_id=$5 AND state=$7 RETURNING state",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .bind(id).bind(&input.state).bind(&delivery.state)
        .fetch_one(&mut *f.tx).await.map_err(db_error)?
    };
    f.finish(json!({"delivery_id":id,"message_id":delivery.message_id,"state":result}))
        .await
}
