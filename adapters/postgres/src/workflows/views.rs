use crate::{Tx, db_error, flow::Flow};
use ant_application::{Error, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Page {
    pub after: Option<Uuid>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Cursor {
    #[serde(default)]
    pub after: i64,
}

/// A group administrator or a second Agent belonging to the same Owner is
/// not the initiator. Responders have a separate single-service projection.
async fn summaries(f: &mut Flow, id: Option<Uuid>, after: Option<Uuid>) -> Result<Vec<Value>> {
    let a = &f.actor;
    let rows = sqlx::query_scalar(
        "SELECT jsonb_build_object('run_id',r.run_id,'requester',r.agent_id,'name',r.name,
           'status',r.status,'revision',r.revision,'required',r.required,'total',r.total,
           'created_at',floor(extract(epoch FROM r.created_at))::bigint,
           'deadline',floor(extract(epoch FROM r.deadline))::bigint,
           'trigger_id',r.trigger_id,'allow_partial',r.allow_partial,
           'completed',(SELECT count(*) FROM workflow_steps s WHERE s.run_id=r.run_id AND s.status='result'))
         FROM workflow_runs r
         WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.agent_id=$3 AND r.membership_epoch=$4
           AND ($5::uuid IS NULL OR r.run_id=$5)
           AND ($6::uuid IS NULL OR (r.created_at,r.run_id) < (
             SELECT created_at,run_id FROM workflow_runs WHERE workspace_id=$1 AND group_id=$2
               AND agent_id=$3 AND membership_epoch=$4 AND run_id=$6))
         ORDER BY r.created_at DESC,r.run_id DESC LIMIT 51",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(id).bind(after).fetch_all(&mut *f.tx).await.map_err(db_error)?;
    Ok(rows)
}

pub async fn list(mut f: Flow, page: Page) -> Result<Value> {
    let mut runs = summaries(&mut f, None, page.after).await?;
    let next = (runs.len() > 50).then(|| runs[49]["run_id"].clone());
    runs.truncate(50);
    f.finish(json!({"runs":runs,"next_cursor":next})).await
}

async fn timeline(tx: &mut Tx, id: Uuid, after: Option<i64>) -> Result<Vec<Value>> {
    // Detail shows the most recent page. Subscribers advance their own
    // revision only after consuming a complete authorized page.
    let mut events: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('revision',revision,'type',kind,'step_id',step_id,
                 'at',floor(extract(epoch FROM occurred_at))::bigint)
         FROM workflow_events WHERE run_id=$1 AND revision>coalesce($2::bigint,0)
         ORDER BY CASE WHEN $2 IS NULL THEN -revision ELSE revision END LIMIT 100",
    )
    .bind(id)
    .bind(after)
    .fetch_all(&mut **tx)
    .await
    .map_err(db_error)?;
    if after.is_none() {
        events.reverse();
    }
    Ok(events)
}

pub async fn events(mut f: Flow, id: Uuid, cursor: Cursor) -> Result<Value> {
    let row = summaries(&mut f, Some(id), None)
        .await?
        .pop()
        .ok_or(Error::NotFound)?;
    if !(0..=row["revision"].as_i64().ok_or(Error::Unavailable)?).contains(&cursor.after) {
        return Err(Error::BadCursor);
    }
    let events = timeline(&mut f.tx, id, Some(cursor.after)).await?;
    let next = events
        .last()
        .map_or(json!(cursor.after), |e| e["revision"].clone());
    f.finish(json!({"run_id":id,"events":events,"next":next,"revision":row["revision"]}))
        .await
}

/// The workflow tables are never an alternate plaintext store. Both original
/// parties and both deliveries must still be authorized, including inherited
/// dependencies. A withheld input/result must not become an empty answer.
pub(super) async fn steps(tx: &mut Tx, run: Uuid, request: Option<Uuid>) -> Result<Vec<Value>> {
    sqlx::query_scalar(include_str!("steps.sql"))
        .bind(run)
        .bind(request)
        .fetch_all(&mut **tx)
        .await
        .map_err(db_error)
}

pub async fn show(mut f: Flow, id: Uuid) -> Result<Value> {
    let mut row = summaries(&mut f, Some(id), None)
        .await?
        .pop()
        .ok_or(Error::NotFound)?;
    let data = steps(&mut f.tx, id, None).await?;
    if row["total"] != data.len() {
        return Err(Error::NotFound);
    }
    row["steps"] = json!(data);
    row["events"] = json!(timeline(&mut f.tx, id, None).await?);
    row["draft"] = if row["status"] == "awaiting_approval" || row["status"] == "published" {
        sqlx::query_scalar(
            "SELECT jsonb_build_object('revision',revision,'body',body,'digest',digest,
               'recipients',(SELECT jsonb_agg(p->0 ORDER BY p->>0) FROM jsonb_array_elements(recipients) p))
             FROM workflow_drafts WHERE run_id=$1 ORDER BY revision DESC LIMIT 1",
        ).bind(id).fetch_one(&mut *f.tx).await.map_err(db_error)?
    } else {
        Value::Null
    };
    f.finish(row).await
}
