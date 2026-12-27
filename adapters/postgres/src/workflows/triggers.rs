//! Finite Owner-approved templates. Event producers submit a named event
//! and a durable source ID, never a replacement workflow or extra arguments.
use super::{dispatch, participant};
use crate::{
    Database, Tx, db_error,
    flow::{Flow, lock_mapping},
    registry,
};
use ant_application::{
    Error, Result, identifier,
    workflows::{Spec, validate_fields},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Trigger {
    workflow: Spec,
    on: Source,
    count: i32,
    ttl_seconds: i32,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Source {
    Timer {
        at: i64,
        interval_seconds: Option<i32>,
    },
    Event {
        name: String,
    },
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    event: String,
    event_id: String,
}

pub async fn create_trigger(mut f: Flow, mut input: Trigger) -> Result<Value> {
    let mapping = f.automation_owner().await?;
    input.workflow.validate()?;
    if !(1..=100).contains(&input.count) || !(60..=2592000).contains(&input.ttl_seconds) {
        return Err(Error::Invalid);
    }
    if let Some(old) = f
        .reserve("trigger_create", "workflow-triggers", &input)
        .await?
    {
        return f.finish(old).await;
    }
    let (name, at, interval) = match input.on {
        Source::Timer {
            at,
            interval_seconds,
        } => {
            let now: i64 =
                sqlx::query_scalar("SELECT floor(extract(epoch FROM clock_timestamp()))::bigint")
                    .fetch_one(&mut *f.tx)
                    .await
                    .map_err(db_error)?;
            if at < now - 60
                || at >= now + i64::from(input.ttl_seconds)
                || (input.count > 1 && interval_seconds.is_none())
                || interval_seconds.is_some_and(|n| !(60..=2592000).contains(&n))
            {
                return Err(Error::Invalid);
            }
            (None, Some(at), interval_seconds)
        }
        Source::Event { name } if identifier(&name) => (Some(name), None, None),
        _ => return Err(Error::Invalid),
    };
    // A newly published, identically named service must never inherit an
    // existing schedule. Resolve once without a debit, recheck on every run.
    for step in &mut input.workflow.steps {
        let a = &f.actor;
        let id: Uuid = sqlx::query_scalar(
            "SELECT service_id FROM live_registry WHERE workspace_id=$1 AND group_id=$2
               AND viewer_id=$3 AND viewer_epoch=$4 AND capability=$5 AND version=$6
               AND can_invoke AND accepting AND ($7::text IS NULL OR agent_id=$7)
               AND ($8::uuid IS NULL OR service_id=$8)
             ORDER BY online DESC, load, service_id LIMIT 1",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(&step.capability)
        .bind(&step.version)
        .bind(&step.provider)
        .bind(step.service_id)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let service = registry::recheck(&mut f.tx, a, id).await?;
        validate_fields(&service.input_schema, &step.input)?;
        f.check_assets(&step.asset_refs, std::slice::from_ref(&service.agent_id))
            .await?;
        step.provider = Some(service.agent_id);
        step.service_id = Some(id);
    }
    input.workflow.validate()?;
    let a = &f.actor;
    let trigger: Uuid = sqlx::query_scalar(
        "INSERT INTO workflow_triggers(workspace_id,group_id,agent_id,membership_epoch,policy_rev,
              spec,event_name,next_due,interval_seconds,remaining,expires_at,federation_id)
         VALUES ($1,$2,$3,$4,$5,$6,$7,to_timestamp($8::bigint),$9,$10,clock_timestamp()+$11::int*interval '1 second',$12)
         RETURNING trigger_id",
    ).bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(f.policy_rev).bind(Json(input.workflow)).bind(name).bind(at).bind(interval)
    .bind(input.count).bind(input.ttl_seconds).bind(mapping).fetch_one(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"trigger_id":trigger,"status":"active"}))
        .await
}

pub async fn triggers(mut f: Flow) -> Result<Value> {
    let a = &f.actor;
    let entries: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('trigger_id',trigger_id,'name',spec->>'name','event',event_name,
              'next_due',floor(extract(epoch FROM next_due))::bigint,'interval_seconds',interval_seconds,
              'remaining',remaining,'expires_at',floor(extract(epoch FROM expires_at))::bigint,
              'status',CASE WHEN status='active' AND expires_at<=clock_timestamp() THEN 'expired'
                            WHEN status='active' AND policy_rev<>$5 THEN 'blocked' ELSE status END,
              'last_error',last_error)
         FROM workflow_triggers WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
         ORDER BY created_at DESC LIMIT 100",
    ).bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(f.policy_rev).fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"triggers":entries})).await
}

pub async fn stop_trigger(mut f: Flow, id: Uuid) -> Result<Value> {
    f.require_owner().await?;
    if let Some(old) = f
        .reserve("trigger_stop", &format!("workflow-triggers/{id}"), &id)
        .await?
    {
        return f.finish(old).await;
    }
    let a = &f.actor;
    sqlx::query(
        "UPDATE workflow_triggers SET status='revoked' WHERE workspace_id=$1 AND group_id=$2
           AND agent_id=$3 AND membership_epoch=$4 AND trigger_id=$5 RETURNING trigger_id",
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
    f.finish(json!({"trigger_id":id,"status":"revoked"})).await
}

async fn advance(tx: &mut Tx, id: Uuid) -> Result<()> {
    sqlx::query(
        "UPDATE workflow_triggers SET remaining=remaining-1,
              status=CASE WHEN remaining=1 THEN 'completed' ELSE 'active' END,
              next_due=CASE WHEN next_due IS NULL OR remaining=1 THEN next_due ELSE
                  next_due + (1+floor(extract(epoch FROM clock_timestamp()-next_due)/interval_seconds))
                       * interval_seconds * interval '1 second' END
          WHERE trigger_id=$1 AND status='active' AND remaining>0 AND expires_at>clock_timestamp()
          RETURNING trigger_id",
    ).bind(id).fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::Expired)?;
    Ok(())
}

pub async fn fire(mut f: Flow, id: Uuid, input: Event) -> Result<Value> {
    if !identifier(&input.event) || !identifier(&input.event_id) {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let (Json(spec), active, mapping) = sqlx::query_as::<_, (Json<Spec>, bool, Option<Uuid>)>(
        "SELECT spec,status='active' AND expires_at>clock_timestamp() AND policy_rev=$7,federation_id
         FROM workflow_triggers WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
             AND membership_epoch=$4 AND trigger_id=$5 AND event_name=$6 FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(&input.event)
    .bind(f.policy_rev)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    lock_mapping(&mut f.tx, mapping).await?;
    if let Some(old) = f
        .reserve(
            "trigger_fire",
            &format!("workflow-triggers/{id}/events"),
            &input,
        )
        .await?
    {
        return f.finish(old).await;
    }
    // A source may redeliver the same event with a different HTTP retry key.
    if let Some(run) = sqlx::query_scalar::<_, Value>(
        "SELECT jsonb_build_object('run_id',run_id,'status',status,'revision',revision)
         FROM workflow_runs WHERE trigger_id=$1 AND event_id=$2",
    )
    .bind(id)
    .bind(&input.event_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    {
        return f.finish(run).await;
    }
    if !active {
        return Err(Error::Conflict);
    }
    let (mut tx, result) = dispatch(f.tx, &f.actor, spec, Some((id, &input.event_id))).await?;
    advance(&mut tx, id).await?;
    f.tx = tx;
    f.finish(result).await
}

#[derive(FromRow)]
struct Timer {
    trigger_id: Uuid,
    federation_id: Option<Uuid>,
    workspace_id: String,
    group_id: String,
    agent_id: String,
    membership_epoch: i64,
    spec: Json<Spec>,
    remaining: i32,
    valid: bool,
}

impl Database {
    pub(super) async fn fire_timer(&self) -> Result<bool> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let Some(timer) = sqlx::query_as::<_,Timer>(
            "SELECT t.trigger_id,t.federation_id,t.workspace_id,t.group_id,t.agent_id,t.membership_epoch,t.spec,t.remaining,
                    t.policy_rev=c.policy_rev AND t.expires_at>clock_timestamp() AS valid
             FROM workflow_triggers t JOIN collaboration_groups c USING(workspace_id,group_id)
             WHERE t.status='active' AND t.next_due<=statement_timestamp()
             ORDER BY t.next_due,t.trigger_id LIMIT 1 FOR UPDATE OF t SKIP LOCKED FOR SHARE OF c",
        ).fetch_optional(&mut *tx).await.map_err(db_error)? else {
            tx.commit().await.map_err(db_error)?;
            return Ok(false);
        };
        let id = timer.trigger_id;
        let result = async {
            if !timer.valid {
                return Err(Error::Stale);
            }
            lock_mapping(&mut tx, timer.federation_id).await?;
            let a = participant(
                &mut tx,
                &timer.workspace_id,
                &timer.group_id,
                &timer.agent_id,
                timer.membership_epoch,
            )
            .await?;
            let event_id = format!("tick-{}", timer.remaining);
            let (mut tx, _) = dispatch(tx, &a, timer.spec.0, Some((id, &event_id))).await?;
            advance(&mut tx, id).await?;
            tx.commit().await.map_err(db_error)
        }
        .await;
        if let Err(error) = result {
            if error == Error::Unavailable {
                return Err(error);
            }
            // The failed transaction was rolled back. Fence against a
            // concurrent successful retry before parking this one schedule.
            sqlx::query(
                "UPDATE workflow_triggers SET status='blocked',last_error=$3
                  WHERE trigger_id=$1 AND remaining=$2 AND status='active'",
            )
            .bind(id)
            .bind(timer.remaining)
            .bind(error.to_string())
            .execute(&self.0)
            .await
            .map_err(db_error)?;
        }
        Ok(true)
    }
}
