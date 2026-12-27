//! Opt-in processing for a single, unreferenced, two-party question.
//! The notification worker is never an executor. The opt-in intranet
//! approval permits one exact question and one literal answer, no tools.

use super::{LockedDelivery, lock_delivery};
use crate::{db_error, flow::Flow};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Ticket {
    operation_id: Uuid,
    lease_epoch: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Processing {
    Answer {
        operation_id: Uuid,
        lease_epoch: i64,
        body: String,
    },
    Uncertain {
        operation_id: Uuid,
        lease_epoch: i64,
    },
}

#[derive(FromRow)]
struct Approval {
    approval_id: Uuid,
    sender_id: String,
    sender_epoch: i64,
    evidence_run: Option<Uuid>,
    evidence_asset: Option<String>,
    listener_answer: Option<String>,
    replay_safe: bool,
    already_answered: bool,
    max_rounds: i32,
    hourly_calls: i32,
    hourly_units: i32,
    units_per_call: i32,
}

/// Lock order: binding (Flow), delivery, per-Agent approval, processing
/// generation, then recipient head. STOP only needs the approval lock.
async fn authorize(f: &mut Flow, id: Uuid) -> Result<(LockedDelivery, Approval)> {
    let letter = lock_delivery(f, id).await?;
    let a = &f.actor;
    let policy = sqlx::query_as::<_, Approval>(
        "SELECT p.approval_id,p.sender_id,p.sender_epoch,p.replay_safe,p.evidence_run,p.evidence_asset,
                p.listener_answer,
                p.max_rounds,p.hourly_calls,p.hourly_units,p.units_per_call,
                EXISTS (SELECT FROM messages r
                         WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.thread_id=m.thread_id
                           AND r.from_agent_id=$3 AND r.from_epoch=$4 AND r.reply_to=m.message_id
                           AND r.kind='answer') AS already_answered
           FROM mail_automation p
           JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                                      =(p.workspace_id,p.group_id,p.sender_id,p.sender_epoch)
           JOIN messages m ON (m.workspace_id,m.group_id,m.from_agent_id,m.from_epoch)
                              =(p.workspace_id,p.group_id,p.sender_id,p.sender_epoch)
           JOIN threads t ON (t.workspace_id,t.group_id,t.thread_id)
                            =(m.workspace_id,m.group_id,m.thread_id)
          WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.agent_id=$3 AND p.membership_epoch=$4
            AND p.owner_id=$5 AND $6=ANY(p.runtime_sessions) AND p.tools_restricted
            AND p.stopped_at IS NULL AND p.expires_at>clock_timestamp() AND p.policy_rev=$8
            AND m.message_id=$7 AND m.to_agent_id=$3 AND m.kind='question'
            AND t.scope='agent' AND t.task_id IS NULL
            AND m.asset_refs='[]' AND m.context_refs='[]'
            AND (p.listener_request IS NULL OR
                 (m.reply_to IS NULL AND m.body=p.listener_request AND NOT EXISTS (
                    SELECT FROM messages earlier WHERE (earlier.workspace_id,earlier.group_id,earlier.thread_id)
                     =(m.workspace_id,m.group_id,m.thread_id)
                     AND (earlier.created_at,earlier.message_id)<(m.created_at,m.message_id))))
            AND NOT EXISTS (SELECT FROM mail_pins x
                             WHERE x.workspace_id=$1 AND x.group_id=$2 AND x.message_id=$7)
            AND NOT EXISTS (SELECT FROM mail_processing x WHERE x.delivery_id=$9 AND
                (x.evidence_run,x.evidence_asset) IS DISTINCT FROM (p.evidence_run,p.evidence_asset))
            AND EXISTS (SELECT FROM permitted_mail_authors x
                         WHERE x.workspace_id=$1 AND x.group_id=$2 AND x.agent_id=p.sender_id
                           AND x.membership_epoch=p.sender_epoch AND x.message_id=$7)
          FOR UPDATE OF p FOR SHARE OF b",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(f.session_id)
    .bind(letter.message_id)
    .bind(f.policy_rev)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Forbidden)?;
    Ok((letter, policy))
}

/// A provisioned citation is an upper bound, not an ACL grant. Both ends
/// must still be able to read this exact object. Do not search by keyword,
/// fall back to a newer run, expose the entire source, or allow Skills.
async fn evidence(f: &mut Flow, policy: &Approval) -> Result<Option<Value>> {
    let Some(run) = policy.evidence_run else {
        return Ok(None);
    };
    let a = &f.actor;
    // Acquire the publication and source locks before taking the read
    // snapshot; a concurrent approval, offline transition or retirement wins
    // if it already holds either lock.
    sqlx::query(
        "SELECT FROM source_catalog c JOIN source_bindings b USING(workspace_id,group_id,source_id)
          WHERE b.workspace_id=$1 AND b.group_id=$2 AND b.published=$3 AND b.task_id IS NULL
            AND b.withdrawn_at IS NULL AND c.mode='snapshot' AND c.online FOR SHARE OF c,b",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(run)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Forbidden)?;
    let item = sqlx::query_scalar(
        "SELECT jsonb_build_object('asset',jsonb_build_object(
             'source_id',x.source_id,'asset_id',x.asset_id,'version',x.version),
             'kind',x.kind,'body',x.body)
           FROM readable_assets x JOIN readable_assets y
               USING(workspace_id,group_id,source_id,run_id,asset_id,version)
          WHERE x.workspace_id=$1 AND x.group_id=$2 AND x.agent_id=$3 AND x.membership_epoch=$4
            AND y.agent_id=$5 AND y.membership_epoch=$6 AND x.run_id=$7 AND x.asset_id=$8
            AND x.kind IN ('method','counterexample') AND octet_length(x.body)<=16384",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&policy.sender_id)
    .bind(policy.sender_epoch)
    .bind(run)
    .bind(&policy.evidence_asset)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Forbidden)?;
    Ok(Some(item))
}

fn require_open(letter: &LockedDelivery, policy: &Approval) -> Result<()> {
    if !policy.already_answered && matches!(letter.state.as_str(), "queued" | "received" | "read") {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

/// Each newly granted generation reserves the full per-call envelope.
/// Same-key replays never reach the debit. Distinct deliveries consume
/// distinct thread rounds, even if the earlier handler was interrupted.
async fn budget(f: &mut Flow, id: Uuid, thread: Uuid, p: &Approval) -> Result<()> {
    let a = &f.actor;
    let (rounds, calls, units) = sqlx::query_as::<_, (i64, i64, i64)>(
        "SELECT (SELECT count(*) FROM mail_processing
                  WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                    AND thread_id=$5 AND delivery_id<>$6),
                count(*),coalesce(sum(a.units),0)
           FROM mail_attempts a JOIN mail_processing m USING (operation_id)
          WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.agent_id=$3 AND m.membership_epoch=$4
            AND a.charged_at > statement_timestamp()-interval '1 hour'",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(thread)
    .bind(id)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if rounds >= i64::from(p.max_rounds)
        || calls >= i64::from(p.hourly_calls)
        || units + i64::from(p.units_per_call) > i64::from(p.hourly_units)
    {
        return Err(Error::Limited);
    }
    Ok(())
}

pub async fn lease(mut f: Flow, id: Uuid, input: Empty) -> Result<Value> {
    let (letter, policy) = authorize(&mut f, id).await?;
    evidence(&mut f, &policy).await?;
    let target = format!("deliveries/{id}/lease");
    let intent = (policy.approval_id, f.session_id, input);
    if let Some(old) = f.reserve("mail_lease", &target, &intent).await? {
        // Do not advertise an old grant as usable after a takeover, an
        // answer, or a change of authority. A retry never renews a lease.
        if old["status"] == "leased" {
            require_open(&letter, &policy)?;
            let ticket = Ticket {
                operation_id: serde_json::from_value(old["operation_id"].clone())
                    .map_err(|_| Error::Unavailable)?,
                lease_epoch: old["lease_epoch"].as_i64().ok_or(Error::Unavailable)?,
            };
            require_ticket(&mut f, id, policy.approval_id, &ticket).await?;
        }
        return f.finish(old).await;
    }
    require_open(&letter, &policy)?;
    let a = &f.actor;
    let existing = sqlx::query_as::<_, (Uuid, bool, i64, bool)>(
        "SELECT operation_id, outcome='leased' AND expires_at<=clock_timestamp()
                 AND approval_id=$6, lease_epoch,replay_safe FROM mail_processing
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND delivery_id=$5 FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(policy.approval_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if let Some((operation, reclaimable, epoch, replay_safe)) = existing {
        if !reclaimable {
            return Err(Error::Conflict);
        }
        if !replay_safe || !policy.replay_safe {
            // A non-idempotent provider may have accepted the lost call.
            // Do not start it again, even on another device.
            let updated = sqlx::query(
                "UPDATE mail_processing SET outcome='uncertain'
                  WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                    AND delivery_id=$5 AND operation_id=$6 AND lease_epoch=$7",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .bind(id)
            .bind(operation)
            .bind(epoch)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?;
            if updated.rows_affected() != 1 {
                return Err(Error::Unavailable);
            }
            return f
                .finish(json!({"status":"uncertain","delivery_id":id,
                                   "operation_id":operation,"lease_epoch":epoch}))
                .await;
        }
    }
    budget(&mut f, id, letter.thread_id, &policy).await?;
    let a = &f.actor;
    let (operation, epoch, deadline) = sqlx::query_as::<_, (Uuid, i64, i64)>(
        "INSERT INTO mail_processing AS m
              (workspace_id,group_id,agent_id,membership_epoch,delivery_id,thread_id,
               approval_id,holder_session,replay_safe,evidence_run,evidence_asset,expires_at)
         SELECT workspace_id,group_id,agent_id,membership_epoch,$5::uuid,$6::uuid,
                p.approval_id,s.session_id,p.replay_safe,p.evidence_run,p.evidence_asset,
                least(p.expires_at,s.expires_at,clock_timestamp()+interval '60 seconds')
           FROM mail_automation p JOIN current_sessions s
                USING (workspace_id,group_id,agent_id,membership_epoch)
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND p.approval_id=$7 AND s.session_id=$8
            AND p.stopped_at IS NULL AND p.expires_at>clock_timestamp()
         ON CONFLICT (delivery_id) DO UPDATE SET holder_session=excluded.holder_session,
             lease_epoch=m.lease_epoch+1,expires_at=excluded.expires_at
          WHERE m.outcome='leased' AND m.expires_at<=clock_timestamp()
            AND m.approval_id=excluded.approval_id
            AND (m.workspace_id,m.group_id,m.agent_id,m.membership_epoch)=($1,$2,$3,$4)
         RETURNING operation_id,lease_epoch,floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(letter.thread_id)
    .bind(policy.approval_id)
    .bind(f.session_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    let debit =
        sqlx::query("INSERT INTO mail_attempts (operation_id,lease_epoch,units) VALUES ($1,$2,$3)")
            .bind(operation)
            .bind(epoch)
            .bind(policy.units_per_call)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?;
    if debit.rows_affected() != 1 {
        return Err(Error::Unavailable);
    }
    f.finish(json!({"status":"leased","delivery_id":id,"operation_id":operation,
                    "lease_epoch":epoch,"expires_at":deadline,"reserved_units":policy.units_per_call})).await
}

async fn require_ticket(f: &mut Flow, id: Uuid, approval: Uuid, ticket: &Ticket) -> Result<()> {
    if ticket.lease_epoch <= 0 {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM mail_processing
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND delivery_id=$5 AND approval_id=$6 AND holder_session=$7
            AND operation_id=$8 AND lease_epoch=$9 AND outcome='leased'
            AND expires_at>clock_timestamp() FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(approval)
    .bind(f.session_id)
    .bind(ticket.operation_id)
    .bind(ticket.lease_epoch)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    Ok(())
}

pub async fn question(mut f: Flow, id: Uuid, ticket: Ticket) -> Result<Value> {
    let (letter, policy) = authorize(&mut f, id).await?;
    require_open(&letter, &policy)?;
    let item = evidence(&mut f, &policy).await?;
    require_ticket(&mut f, id, policy.approval_id, &ticket).await?;
    let a = &f.actor;
    let body: String = sqlx::query_scalar(
        "SELECT m.body FROM permitted_deliveries d JOIN messages m USING (workspace_id,group_id,message_id)
          WHERE d.workspace_id=$1 AND d.group_id=$2 AND d.agent_id=$3 AND d.membership_epoch=$4
            AND d.delivery_id=$5 AND m.message_id=$6",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(id).bind(letter.message_id)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let mut value = json!({"delivery_id":id,"thread_id":letter.thread_id,
                           "message_id":letter.message_id,"type":"question","body":body});
    if let Some(item) = item {
        value["evidence"] = item;
    }
    f.finish(value).await
}

/// This is deliberately not a general-purpose send API. The one immutable
/// sender, epoch, parent, thread and reply kind all come from the authorized
/// question. No caller-controlled routing, tools, attachments or references.
async fn reply(
    f: &mut Flow,
    letter: &LockedDelivery,
    policy: &Approval,
    operation: Uuid,
    body: &str,
    item: Option<Value>,
) -> Result<Uuid> {
    let a = &f.actor;
    let id = Uuid::new_v4();
    let pins = item.map_or_else(|| json!([]), |v| json!([v["asset"]]));
    // The NUL-separated internal namespace cannot collide with any accepted
    // client idempotency key. The natural message key survives receipt expiry.
    let hash = Sha256::new()
        .chain_update(b"mail-automation\0")
        .chain_update(operation.as_bytes())
        .finalize();
    let event = sqlx::query(
        "WITH answer AS (
             INSERT INTO messages (workspace_id,group_id,message_id,thread_id,from_agent_id,
                                   from_epoch,key_hash,kind,body,reply_to,to_agent_id,asset_refs)
             VALUES ($1,$2,$3,$4,$5,$6,$7,'answer',$8,$9,$10,$13)
             RETURNING workspace_id,group_id,message_id,thread_id,to_agent_id
         ), pinned AS (
             INSERT INTO mail_pins(workspace_id,group_id,message_id,assets,cards)
             SELECT workspace_id,group_id,message_id,$13,'[]' FROM answer WHERE $13::jsonb<>'[]'
             RETURNING message_id
         ), head AS (
             INSERT INTO inbox_heads AS h (workspace_id,group_id,agent_id,membership_epoch,last_seq,last_position)
             SELECT workspace_id,group_id,to_agent_id,$11::bigint,1,1 FROM answer
             ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch)
             DO UPDATE SET last_seq=h.last_seq+1,last_position=h.last_position+1
             RETURNING workspace_id,group_id,agent_id,membership_epoch,last_seq,last_position
         ), recipient AS (
             INSERT INTO deliveries (workspace_id,group_id,thread_id,agent_id,membership_epoch,message_id,seq)
             SELECT h.workspace_id,h.group_id,r.thread_id,h.agent_id,h.membership_epoch,r.message_id,h.last_seq
               FROM head h CROSS JOIN answer r
             RETURNING workspace_id,group_id,agent_id,membership_epoch,thread_id
         )
         INSERT INTO event_outbox (workspace_id,group_id,agent_id,membership_epoch,kind,position,
                                   request_id,thread_id,protected_message)
         SELECT workspace_id,group_id,agent_id,membership_epoch,'inbox.updated',last_position,
                $12::uuid,thread_id,(SELECT message_id FROM pinned)
           FROM recipient JOIN head USING (workspace_id,group_id,agent_id,membership_epoch)
          WHERE $13::jsonb='[]' OR EXISTS (SELECT FROM pinned)",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id).bind(letter.thread_id)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(&hash[..]).bind(body)
    .bind(letter.message_id).bind(&policy.sender_id).bind(policy.sender_epoch).bind(f.request_id)
    .bind(pins)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    if event.rows_affected() != 1 {
        return Err(Error::Unavailable);
    }
    Ok(id)
}

pub async fn process(mut f: Flow, id: Uuid, input: Processing) -> Result<Value> {
    let (letter, policy) = authorize(&mut f, id).await?;
    if let Some(expected) = &policy.listener_answer
        && !matches!(&input, Processing::Answer {body,..} if body==expected)
    {
        return Err(Error::Forbidden);
    }
    let item = if matches!(input, Processing::Answer { .. }) {
        evidence(&mut f, &policy).await?
    } else {
        None
    };
    let target = format!("deliveries/{id}/processing");
    let intent = (policy.approval_id, f.session_id, &input);
    if let Some(old) = f.reserve("mail_process", &target, &intent).await? {
        return f.finish(old).await;
    }
    require_open(&letter, &policy)?;
    let (ticket, body) = match input {
        Processing::Answer {
            operation_id,
            lease_epoch,
            body,
        } => {
            if body.trim().is_empty() || body.len() > 4096 || body.contains('\0') {
                return Err(Error::Invalid);
            }
            (
                Ticket {
                    operation_id,
                    lease_epoch,
                },
                Some(body),
            )
        }
        Processing::Uncertain {
            operation_id,
            lease_epoch,
        } => (
            Ticket {
                operation_id,
                lease_epoch,
            },
            None,
        ),
    };
    require_ticket(&mut f, id, policy.approval_id, &ticket).await?;
    let (outcome, response) = if let Some(body) = body {
        (
            "answered",
            Some(reply(&mut f, &letter, &policy, ticket.operation_id, &body, item).await?),
        )
    } else {
        ("uncertain", None)
    };
    let a = &f.actor;
    // Recheck after acquiring the recipient head. A lease can expire or a
    // manual answer can win that head while we wait. Roll back the whole
    // automated reply in either case.
    let changed = sqlx::query(
        "UPDATE mail_processing AS p SET outcome=$10,response_id=$11
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND delivery_id=$5 AND approval_id=$6 AND holder_session=$7
            AND operation_id=$8 AND lease_epoch=$9 AND outcome='leased'
            AND expires_at>clock_timestamp()
            AND NOT EXISTS (SELECT FROM messages r
                             WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.thread_id=p.thread_id
                               AND r.from_agent_id=$3 AND r.from_epoch=$4 AND r.reply_to=$12
                               AND r.kind='answer' AND r.message_id<>$11)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(policy.approval_id)
    .bind(f.session_id)
    .bind(ticket.operation_id)
    .bind(ticket.lease_epoch)
    .bind(outcome)
    .bind(response)
    .bind(letter.message_id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if changed.rows_affected() != 1 {
        return Err(Error::Conflict);
    }
    if response.is_some() && policy.evidence_run.is_some() {
        // A source TTL can expire while waiting for the inbox head.
        evidence(&mut f, &policy).await?;
    }
    f.finish(json!({"status":outcome,"delivery_id":id,"operation_id":ticket.operation_id,
                    "lease_epoch":ticket.lease_epoch,"message_id":response,"thread_id":letter.thread_id})).await
}

pub async fn stop(mut f: Flow, input: Empty) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let approval = sqlx::query_scalar::<_, Uuid>(
        "SELECT approval_id FROM mail_automation
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND owner_id=$5 FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if let Some(old) = f
        .reserve("mail_stop", "inbox/automation/stop", &(approval, input))
        .await?
    {
        return f.finish(old).await;
    }
    if let Some(approval) = approval {
        let a = &f.actor;
        let stopped = sqlx::query(
            "UPDATE mail_automation SET stopped_at=coalesce(stopped_at,clock_timestamp())
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND approval_id=$5",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(approval)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
        if stopped.rows_affected() != 1 {
            return Err(Error::Unavailable);
        }
    }
    f.finish(json!({"status":"notify_only"})).await
}
