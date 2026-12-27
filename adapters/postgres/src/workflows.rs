//! Atomic, capability-routed fan-out and versioned fan-in. The only transport
//! is the transactional mailbox. Neither the clock nor a runner reads private
//! history or interprets an ordinary message as a command.

mod approvals;
mod clock;
mod grants;
mod runtime;
mod triggers;
mod views;

pub use approvals::{approve, draft};
pub use grants::{Grant, Runtime, grant, grants, revoke};
pub use triggers::{Event, Trigger, create_trigger, fire, stop_trigger, triggers};
pub use views::{Cursor, Page, events, list, show};

use crate::{Principal, Tx, commands::protocol_mail, db_error, flow::Flow, registry};
use ant_application::{
    AssetRef, Error, Kind, Result, SendMessage, Target,
    workflows::{self, Command, Control, PROTOCOL, Spec},
};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow)]
struct Run {
    run_id: Uuid,
    agent_id: String,
    membership_epoch: i64,
    status: String,
    revision: i64,
    required: i32,
    allow_partial: bool,
}

/// Every change takes the run lock first; concurrent replies on different
/// devices see one another's effects when computing the completion threshold.
async fn lock_run(tx: &mut Tx, actor: &Principal, id: Uuid) -> Result<Run> {
    sqlx::query_as(
        "SELECT run_id,agent_id,membership_epoch,status,revision,required,allow_partial
           FROM workflow_runs WHERE workspace_id=$1 AND group_id=$2 AND run_id=$3 FOR UPDATE",
    )
    .bind(&actor.workspace_id)
    .bind(&actor.group_id)
    .bind(id)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

async fn owned(f: &mut Flow, id: Uuid) -> Result<Run> {
    let run = lock_run(&mut f.tx, &f.actor, id).await?;
    if run.agent_id != f.actor.agent_id || run.membership_epoch != f.actor.membership_epoch {
        return Err(Error::NotFound);
    }
    Ok(run)
}

async fn record(tx: &mut Tx, run: Uuid, step: Option<&str>, kind: &str) -> Result<i64> {
    sqlx::query_scalar(
        "WITH bump AS (
            UPDATE workflow_runs SET revision=revision+1 WHERE run_id=$1 RETURNING run_id,revision)
         INSERT INTO workflow_events(run_id,revision,step_id,kind)
         SELECT run_id,revision,$2,$3 FROM bump RETURNING revision",
    )
    .bind(run)
    .bind(step)
    .bind(kind)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

async fn transition(tx: &mut Tx, run: Uuid, status: &str) -> Result<i64> {
    sqlx::query("UPDATE workflow_runs SET status=$2 WHERE run_id=$1")
        .bind(run)
        .bind(status)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    record(tx, run, None, status).await
}

async fn participant(
    tx: &mut Tx,
    workspace: &str,
    group: &str,
    agent: &str,
    epoch: i64,
) -> Result<Principal> {
    let (owner_id, view_id) = sqlx::query_as(
        "SELECT owner_id,view_id FROM current_bindings
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND NOT EXISTS (SELECT FROM support_groups WHERE workspace_id=$1 AND group_id=$2)
          FOR SHARE",
    )
    .bind(workspace)
    .bind(group)
    .bind(agent)
    .bind(epoch)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok(Principal {
        workspace_id: workspace.to_owned(),
        group_id: group.to_owned(),
        agent_id: agent.to_owned(),
        membership_epoch: epoch,
        owner_id,
        view_id,
    })
}

fn direct(
    to: &str,
    kind: Kind,
    body: String,
    parent: Option<Uuid>,
    asset_refs: Vec<AssetRef>,
) -> SendMessage {
    SendMessage {
        target: Target::Agent { id: to.to_owned() },
        kind,
        body,
        reply_to: parent,
        thread_id: None,
        task_id: None,
        asset_refs,
        context_refs: Vec::new(),
    }
}

pub async fn start(mut f: Flow, spec: Spec) -> Result<Value> {
    spec.validate()?;
    if let Some(old) = f.reserve("workflow_start", "workflows", &spec).await? {
        return f.finish(old).await;
    }
    let (tx, receipt) = dispatch(f.tx, &f.actor, spec, None).await?;
    f.tx = tx;
    f.finish(receipt).await
}

/// Validate all routes before the first delivery. Charge each provider's
/// quota here, not during discovery. A failed last step rolls back all charges.
async fn dispatch(
    mut tx: Tx,
    actor: &Principal,
    spec: Spec,
    trigger: Option<(Uuid, &str)>,
) -> Result<(Tx, Value)> {
    let required = spec.validate()?;
    let run = Uuid::new_v4();
    let mut steps = spec.steps;
    steps.sort_by(|a, b| {
        (&a.capability, &a.version, &a.provider).cmp(&(&b.capability, &b.version, &b.provider))
    });
    let mut resolved = Vec::with_capacity(steps.len());
    for mut step in steps {
        let service = registry::route(
            &mut tx,
            actor,
            &step.capability,
            &step.version,
            step.provider.as_deref(),
        )
        .await?;
        if step.service_id.is_some_and(|id| id != service.service_id) {
            return Err(Error::Stale);
        }
        workflows::validate_fields(&service.input_schema, &step.input)?;
        if let Some(pin) = &service.asset
            && !step.asset_refs.contains(pin)
        {
            step.asset_refs.push(pin.clone());
        }
        workflows::pins(&step.asset_refs)?;
        resolved.push((service, step));
    }
    // Consistent recipient lock order across overlapping batches.
    resolved.sort_by(|(a, _), (b, _)| a.agent_id.cmp(&b.agent_id));
    let deadline: i64 = sqlx::query_scalar(
        "INSERT INTO workflow_runs(run_id,workspace_id,group_id,agent_id,membership_epoch,
              name,total,required,allow_partial,deadline,trigger_id,event_id)
         VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,clock_timestamp()+$10::int*interval '1 second',$11,$12)
         RETURNING floor(extract(epoch FROM deadline))::bigint",
    )
    .bind(run)
    .bind(&actor.workspace_id)
    .bind(&actor.group_id)
    .bind(&actor.agent_id)
    .bind(actor.membership_epoch)
    .bind(&spec.name)
    .bind(resolved.len() as i32)
    .bind(required)
    .bind(spec.allow_partial)
    .bind(spec.timeout_seconds)
    .bind(trigger.map(|t| t.0))
    .bind(trigger.map(|t| t.1))
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let mut rev = record(&mut tx, run, None, "started").await?;
    for (service, step) in resolved {
        let request = Uuid::new_v4();
        let envelope = json!({
            "protocol":PROTOCOL,"type":"request","run_id":run,"request_id":request,
            "step_id":step.step_id,"capability":step.capability,"version":step.version,
            "service_id":service.service_id,"deadline":deadline,"input":step.input
        });
        // `info` deliberately does not enable the legacy single-question handler.
        let mail = direct(
            &service.agent_id,
            Kind::Info,
            envelope.to_string(),
            None,
            step.asset_refs,
        );
        let (next, message) = protocol_mail(tx, actor, request, mail).await?;
        tx = next;
        sqlx::query(
            "INSERT INTO workflow_steps(request_id,step_id,workspace_id,group_id,run_id,
             agent_id,membership_epoch,service_id,capability,version,replay_safe,message_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12)",
        )
        .bind(request)
        .bind(&step.step_id)
        .bind(&actor.workspace_id)
        .bind(&actor.group_id)
        .bind(run)
        .bind(&service.agent_id)
        .bind(service.membership_epoch)
        .bind(service.service_id)
        .bind(&step.capability)
        .bind(&step.version)
        .bind(service.replay_safe)
        .bind(message)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        rev = record(&mut tx, run, Some(&step.step_id), "request").await?;
    }
    Ok((tx, json!({"run_id":run,"status":"running","revision":rev})))
}

/// Fence any outstanding holders on cancellation, timeout or early quorum.
/// Nothing here acknowledges a mailbox delivery on behalf of another person.
async fn close_open(tx: &mut Tx, run: Uuid, reason: &str) -> Result<()> {
    let steps: Vec<String> = sqlx::query_scalar(
        "UPDATE workflow_steps SET status=$2,holder=NULL,lease_until=NULL,updated_at=clock_timestamp()
           WHERE run_id=$1 AND status IN ('pending','accepted','progress','uncertain')
           RETURNING step_id",
    ).bind(run).bind(reason).fetch_all(&mut **tx).await.map_err(db_error)?;
    for step in steps {
        record(tx, run, Some(&step), reason).await?;
    }
    Ok(())
}

async fn converge(tx: &mut Tx, run: &Run) -> Result<()> {
    let (results, open, uncertain) = sqlx::query_as::<_, (i32, i32, i32)>(
        "SELECT count(*) FILTER(WHERE status='result')::int,
                count(*) FILTER(WHERE status IN ('pending','accepted','progress'))::int,
                count(*) FILTER(WHERE status='uncertain')::int
         FROM workflow_steps WHERE run_id=$1",
    )
    .bind(run.run_id)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    let status = workflows::converge(run.required, run.allow_partial, results, open, uncertain);
    if status != run.status {
        if status == "ready" && open > 0 {
            close_open(tx, run.run_id, "cancelled").await?;
        }
        transition(tx, run.run_id, status).await?;
    }
    Ok(())
}

pub async fn control(mut f: Flow, id: Uuid, input: Control) -> Result<Value> {
    let run = owned(&mut f, id).await?;
    if let Some(old) = f
        .reserve(
            "workflow_control",
            &format!("workflows/{id}/control"),
            &input,
        )
        .await?
    {
        return f.finish(old).await;
    }
    if run.revision != input.revision {
        return Err(Error::Stale);
    }
    let status = input.action.next(&run.status)?;
    if matches!(input.action, Command::Cancel) {
        close_open(&mut f.tx, id, "cancelled").await?;
    }
    let revision = transition(&mut f.tx, id, status).await?;
    f.finish(json!({"run_id":id,"status":status,"revision":revision}))
        .await
}
