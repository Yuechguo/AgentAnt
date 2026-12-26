//! Task grants, task-scoped evidence and write serialization. One authorization
//! and one Flow transaction cover the business write, receipt and audit.
mod consultations;
mod plans;
mod work;

pub use consultations::*;
pub use plans::*;
pub use work::*;

use crate::flow::{AssetRef, Flow, valid_id};
use crate::{Principal, Tx, db_error};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{postgres::PgQueryResult, types::Json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CreateTask {
    task_id: String,
    participants: Vec<String>,
    #[serde(default)]
    observers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaskList {
    mine: Option<bool>,
    after: Option<String>,
    limit: Option<i64>,
}

fn valid(ok: bool) -> Result<()> {
    if ok { Ok(()) } else { Err(Error::Invalid) }
}

fn text(s: &str, max: usize) -> bool {
    !s.trim().is_empty() && !s.contains('\0') && s.len() <= max
}

fn ids(values: &[String]) -> bool {
    values.len() <= 16
        && values.iter().all(|s| valid_id(s))
        && values.iter().collect::<BTreeSet<_>>().len() == values.len()
}

fn one(done: PgQueryResult) -> Result<()> {
    if done.rows_affected() == 1 {
        Ok(())
    } else {
        Err(Error::Conflict)
    }
}

type Members = BTreeMap<String, String>; // selected agent -> authenticated owner

async fn participants(f: &mut Flow, task: &str) -> Result<Members> {
    valid(valid_id(task))?;
    f.require_task(task).await?;
    let a = &f.actor;
    let rows = sqlx::query_as::<_, (String, String)>(
        "SELECT p.agent_id,p.owner_id FROM task_parties p JOIN task_agents g
           USING (workspace_id,group_id,task_id,agent_id,membership_epoch)
          WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.task_id=$3 AND p.participant
            AND (p.agent_id<>$4 OR p.membership_epoch=$5)
          ORDER BY p.agent_id FOR SHARE OF g",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let members: Members = rows.into_iter().collect();
    if members.get(&a.agent_id) != Some(&a.owner_id) {
        return Err(Error::NotFound);
    }
    Ok(members)
}

// Acquire after the operation key, always before individual items. No room
// activity (including a first-round ballot) changes the public timestamp.
async fn lock_task(tx: &mut Tx, a: &Principal, task: &str, private: bool) -> Result<()> {
    let sql = if private {
        "SELECT FROM tasks WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 FOR UPDATE"
    } else {
        "UPDATE tasks SET updated_at=clock_timestamp() WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 RETURNING task_id"
    };
    sqlx::query(sql)
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
    Ok(())
}

/// Called by the original G0 command *before* locking the item. Claim still
/// uses that command's version check, unique receipt, audit and outbox.
pub(crate) async fn check_claim(
    tx: &mut Tx,
    actor: &Principal,
    task_id: &str,
    item_id: &str,
    plan_rev: &str,
) -> Result<()> {
    lock_task(tx, actor, task_id, false).await?;
    let (eligible, current, confirmed, ready): (bool,bool,bool,bool) = sqlx::query_as(
        "SELECT w.agent_id=ANY(w.eligible), w.plan_rev=$6,
                CASE WHEN w.provisioned THEN w.agreed_plan_rev IS NOT DISTINCT FROM w.plan_rev
                     ELSE EXISTS (SELECT FROM agreements c WHERE c.workspace_id=$1 AND c.group_id=$2
                         AND c.task_id=$3 AND c.topic_id=w.topic_id AND c.plan_rev=w.plan_rev AND c.owner_id=w.owner_id)
                END, w.state='available' AND w.plans_ready AND w.dependencies_visible
           FROM task_work_for_reader w
          WHERE w.workspace_id=$1 AND w.group_id=$2 AND w.task_id=$3 AND w.item_id=$4
            AND w.agent_id=$5 AND w.membership_epoch=$7 AND w.can_claim",
    )
    .bind(&actor.workspace_id).bind(&actor.group_id).bind(task_id).bind(item_id)
    .bind(&actor.agent_id).bind(plan_rev).bind(actor.membership_epoch)
    .fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    if !current {
        return Err(Error::Stale);
    }
    if !eligible {
        return Err(Error::Forbidden);
    }
    if !confirmed {
        return Err(Error::Stale);
    }
    if !ready {
        return Err(Error::ClaimConflict);
    }
    Ok(())
}

async fn start(
    f: &mut Flow,
    task: &str,
    op: &str,
    path: &str,
    data: &impl Serialize,
) -> Result<Option<Value>> {
    let target = format!("tasks/{task}/{path}");
    if let Some(old) = f.reserve(op, &target, data).await? {
        if let Some(packet) = old.get("packet_id") {
            let id = serde_json::from_value(packet.clone()).map_err(|_| Error::Unavailable)?;
            require_packet(f, task, id).await?;
            // An exceptional handoff may refer to a separately submitted
            // result. Revoking that result hides the handoff as well.
            if let Some(result) = old.get("result_id").filter(|v| *v != packet) {
                let result =
                    serde_json::from_value(result.clone()).map_err(|_| Error::Unavailable)?;
                require_packet(f, task, result).await?;
            }
        }
        return Ok(Some(old));
    }
    lock_task(&mut f.tx, &f.actor, task, path.starts_with("consultations")).await?;
    Ok(None)
}

async fn check_evidence(
    f: &mut Flow,
    task: &str,
    refs: &[AssetRef],
    readers: &[String],
) -> Result<()> {
    valid(refs.len() <= 16 && refs.iter().collect::<BTreeSet<_>>().len() == refs.len())?;
    // Enforce not only each reader's pin but also the source's task scope.
    crate::flow::check_assets(&mut f.tx, &f.actor, refs, readers, Some(task)).await
}

async fn packet(f: &mut Flow, task: &str, refs: &[AssetRef], readers: &[String]) -> Result<()> {
    let a = &f.actor;
    let count = sqlx::query(
        "INSERT INTO task_packets (workspace_id,group_id,task_id,packet_id,agent_id,membership_epoch,refs,pins)
         SELECT $1,$2,$3,$4,m.agent_id,m.membership_epoch,$5,p.anchors
           FROM task_parties m CROSS JOIN LATERAL (
             SELECT coalesce(jsonb_agg(jsonb_build_object('source_id',r.source_id,'asset_id',r.asset_id,
                         'version',r.version,'binding_id',v.binding_id,'run_id',v.run_id)),'[]') AS anchors
               FROM jsonb_to_recordset($5::jsonb) AS r(source_id text,asset_id text,version text)
               JOIN visible_assets v USING (source_id,asset_id,version)
              WHERE v.workspace_id=$1 AND v.group_id=$2 AND v.agent_id=m.agent_id AND v.membership_epoch=m.membership_epoch
                AND (v.task_id IS NULL OR v.task_id=$3)
           ) p
          WHERE m.workspace_id=$1 AND m.group_id=$2 AND m.task_id=$3 AND m.participant
            AND m.agent_id=ANY($6) AND jsonb_array_length(p.anchors)=jsonb_array_length($5)",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(f.request_id)
    .bind(Json(refs)).bind(readers).execute(&mut *f.tx).await.map_err(db_error)?;
    if count.rows_affected() != readers.len() as u64 {
        return Err(Error::NotFound);
    }
    Ok(())
}

async fn require_packet(f: &mut Flow, task: &str, id: Uuid) -> Result<()> {
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM readable_task_packets WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
           AND agent_id=$4 AND membership_epoch=$5 AND packet_id=$6",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok(())
}

pub async fn create(mut f: Flow, mut data: CreateTask) -> Result<Value> {
    data.participants.sort();
    data.observers.sort();
    valid(
        valid_id(&data.task_id)
            && ids(&data.participants)
            && ids(&data.observers)
            && data.participants.contains(&f.actor.agent_id)
            && data.participants.len() >= 2
            && !data
                .observers
                .iter()
                .any(|id| data.participants.contains(id)),
    )?;
    let a = &f.actor;
    let (participants, observers, owners): (Vec<Uuid>, Vec<Uuid>, i64) = sqlx::query_as(
        "SELECT coalesce(array_agg(view_id) FILTER (WHERE agent_id=ANY($3)),'{}'),
                coalesce(array_agg(view_id) FILTER (WHERE agent_id=ANY($4)),'{}'),
                count(DISTINCT owner_id) FILTER (WHERE agent_id=ANY($3))
           FROM current_bindings WHERE workspace_id=$1 AND group_id=$2
            AND (agent_id=ANY($3) OR agent_id=ANY($4))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&data.participants)
    .bind(&data.observers)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if participants.len() != data.participants.len() || observers.len() != data.observers.len() {
        return Err(Error::NotFound);
    }
    valid(owners >= 2)?;
    if let Some(old) = f.reserve("create_task", "tasks", &data).await? {
        let a = &f.actor;
        sqlx::query(
            "SELECT FROM tasks t JOIN task_parties m USING (workspace_id,group_id,task_id)
              WHERE t.workspace_id=$1 AND t.group_id=$2 AND t.task_id=$3
                AND m.agent_id=$4 AND m.membership_epoch=$5 AND m.participant
                AND t.participant_views @> $6 AND t.observer_views @> $7",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&data.task_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(&participants)
        .bind(&observers)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO tasks (workspace_id,group_id,task_id,lead_id,lead_epoch,participant_views,observer_views)
         VALUES ($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&data.task_id).bind(&a.agent_id)
    .bind(a.membership_epoch).bind(&participants).bind(&observers)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    let grants = sqlx::query(
        "WITH selected AS MATERIALIZED (
             SELECT agent_id,membership_epoch,CASE WHEN view_id=ANY($4) THEN gen_random_uuid() END AS grant_id
               FROM current_bindings WHERE workspace_id=$1 AND group_id=$2
                AND (view_id=ANY($4) OR view_id=ANY($5))
         )
         INSERT INTO task_agents (workspace_id,group_id,task_id,agent_id,membership_epoch,can_claim,mail_grant_id,task_grant_id)
         SELECT $1,$2,$3,agent_id,membership_epoch,grant_id IS NOT NULL,grant_id,grant_id FROM selected",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&data.task_id).bind(&participants).bind(&observers)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    if grants.rows_affected() != (participants.len() + observers.len()) as u64 {
        return Err(Error::Unavailable);
    }
    f.finish(json!({"task_id":data.task_id,"status":"created"}))
        .await
}

pub async fn list(mut f: Flow, p: TaskList) -> Result<Value> {
    let limit = p.limit.unwrap_or(25);
    valid(
        p.mine.unwrap_or(true)
            && (1..=50).contains(&limit)
            && p.after.as_deref().is_none_or(valid_id),
    )?;
    let a = &f.actor;
    if let Some(cursor) = &p.after {
        sqlx::query(
            "SELECT FROM task_parties WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                AND membership_epoch=$4 AND task_id=$5",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(cursor)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::BadCursor)?;
    }
    let mut cards: Vec<Value> = sqlx::query_scalar(
        r#"SELECT card FROM task_cards WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
             AND membership_epoch=$4 AND ($5::text IS NULL OR task_id COLLATE "C" > $5)
            ORDER BY task_id COLLATE "C" LIMIT $6"#,
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(p.after)
    .bind(limit + 1)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = if cards.len() > limit as usize {
        cards.pop();
        cards.last().map(|v| &v["task_id"])
    } else {
        None
    };
    f.finish(json!({"tasks":cards,"next_cursor":next})).await
}

/// Also used by bootstrap, inside its existing repeatable-read transaction.
/// Do not reserve, commit, fetch mail, or include a consultation here.
pub(crate) async fn summary(f: &mut Flow, task_id: &str) -> Result<Value> {
    valid(valid_id(task_id))?;
    let a = &f.actor;
    sqlx::query_scalar(include_str!("tasks/summary.sql"))
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)
}

pub async fn detail(mut f: Flow, task: &str) -> Result<Value> {
    let mut value = summary(&mut f, task).await?;
    if value["role"] == "participant" {
        let a = &f.actor;
        let extra: Value = sqlx::query_scalar(include_str!("tasks/history.sql"))
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(task)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .fetch_one(&mut *f.tx)
            .await
            .map_err(db_error)?;
        let Value::Object(fields) = extra else {
            return Err(Error::Unavailable);
        };
        value
            .as_object_mut()
            .ok_or(Error::Unavailable)?
            .extend(fields);
    }
    f.finish(value).await
}
