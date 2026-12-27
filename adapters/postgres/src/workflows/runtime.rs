use super::{Page, Run, Runtime, converge, direct, lock_run, participant, record, views};
use crate::{commands::protocol_mail, db_error, registry};
use ant_application::{
    Error, Kind, Result,
    workflows::{Action, MAX_ATTEMPTS, PROTOCOL, pins, validate_fields},
};
use serde_json::{Value, json};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(FromRow)]
struct Request {
    step_id: String,
    message_id: Uuid,
    response_id: Option<Uuid>,
    status: String,
    progress: i32,
    attempts: i32,
    holder: Option<Uuid>,
    lease_epoch: i64,
    live: bool,
    before_deadline: bool,
}

impl Runtime {
    /// Metadata only. In particular, a delegated poller has no blanket right
    /// to read the service's inputs, other inbox messages, or even a sibling
    /// service published by the same Agent.
    pub async fn queue(mut self, page: Page) -> Result<Value> {
        let a = &self.f.actor;
        let mut requests: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('run_id',s.run_id,'service_id',s.service_id,
                'request_id',s.request_id,'step_id',s.step_id,'capability',s.capability,
                'version',s.version,'requester',r.agent_id,'status',s.status,'mode',v.mode,
                'deadline',floor(extract(epoch FROM r.deadline))::bigint,'attempts',s.attempts)
             FROM workflow_steps s JOIN workflow_runs r USING(workspace_id,group_id,run_id)
             JOIN live_registry v ON (v.workspace_id,v.group_id,v.service_id,v.viewer_id,v.viewer_epoch)
                   =(s.workspace_id,s.group_id,s.service_id,r.agent_id,r.membership_epoch)
             JOIN permitted_deliveries d ON (d.workspace_id,d.group_id,d.agent_id,d.membership_epoch,d.message_id)
                   =(s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.message_id)
             WHERE s.workspace_id=$1 AND s.group_id=$2 AND s.agent_id=$3 AND s.membership_epoch=$4
               AND s.service_id=$5 AND ($6::uuid IS NULL OR s.request_id>$6)
               AND s.status IN ('pending','uncertain') AND r.status='running'
               AND r.deadline>clock_timestamp() AND v.can_invoke AND d.state NOT IN ('expired','revoked')
             ORDER BY s.request_id LIMIT 51",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .bind(self.service.service_id).bind(page.after).fetch_all(&mut *self.f.tx).await.map_err(db_error)?;
        let next = (requests.len() > 50).then(|| requests[49]["request_id"].clone());
        requests.truncate(50);
        self.f
            .finish(json!({"requests":requests,"next_cursor":next}))
            .await
    }

    async fn request(&mut self, id: Uuid) -> Result<(Run, Request)> {
        let f = &mut self.f;
        let a = &f.actor;
        let run_id = sqlx::query_scalar(
            "SELECT run_id FROM workflow_steps WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
               AND membership_epoch=$4 AND service_id=$5 AND request_id=$6",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .bind(self.service.service_id).bind(id).fetch_optional(&mut *f.tx).await.map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let run = lock_run(&mut f.tx, a, run_id).await?;
        let caller = participant(
            &mut f.tx,
            &a.workspace_id,
            &a.group_id,
            &run.agent_id,
            run.membership_epoch,
        )
        .await?;
        let service = registry::recheck(&mut f.tx, &caller, self.service.service_id).await?;
        if (service.agent_id, service.membership_epoch) != (a.agent_id.clone(), a.membership_epoch)
        {
            return Err(Error::NotFound);
        }
        let step = sqlx::query_as(
            "SELECT s.step_id,s.message_id,s.response_id,s.status,s.progress,s.attempts,
                    s.holder,s.lease_epoch,coalesce(s.lease_until>clock_timestamp(),false) AS live,
                    r.deadline>clock_timestamp() AS before_deadline
             FROM workflow_steps s JOIN workflow_runs r USING(workspace_id,group_id,run_id)
             JOIN deliveries d ON (d.workspace_id,d.group_id,d.agent_id,d.membership_epoch,d.message_id)
                  =(s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.message_id)
             WHERE s.request_id=$1 AND d.state NOT IN ('expired','revoked')
               AND EXISTS (SELECT FROM permitted_deliveries p WHERE p.delivery_id=d.delivery_id)
               AND EXISTS (SELECT FROM permitted_mail_authors m WHERE
                   (m.workspace_id,m.group_id,m.agent_id,m.membership_epoch,m.message_id)
                   =(r.workspace_id,r.group_id,r.agent_id,r.membership_epoch,s.message_id))
             FOR UPDATE OF s FOR SHARE OF d",
        ).bind(id).fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
        Ok((run, step))
    }

    pub async fn show(mut self, id: Uuid) -> Result<Value> {
        let (run, step) = self.request(id).await?;
        if self.delegated
            && (run.status != "running"
                || !step.before_deadline
                || !step.live
                || step.holder != Some(self.f.session_id))
        {
            return Err(Error::Forbidden);
        }
        let mut data = views::steps(&mut self.f.tx, run.run_id, Some(id))
            .await?
            .pop()
            .ok_or(Error::NotFound)?;
        data["mode"] = json!(self.service.mode);
        data["run_status"] = json!(run.status);
        self.f.finish(data).await
    }

    async fn accept(mut self, run: Run, step: Request, id: Uuid, takeover: bool) -> Result<Value> {
        let manual = takeover || self.service.mode == "interactive";
        if takeover {
            if !matches!(
                step.status.as_str(),
                "pending" | "accepted" | "progress" | "uncertain"
            ) {
                return Err(Error::Conflict);
            }
        } else {
            if (self.service.mode == "delegated") != self.delegated {
                return Err(Error::Forbidden);
            }
            if step.status != "pending" || step.attempts >= MAX_ATTEMPTS {
                return Err(Error::ClaimConflict);
            }
        }
        self.debit().await?;
        let mut f = self.f;
        let kind = if takeover { "takeover" } else { "accept" };
        let envelope = json!({"protocol":PROTOCOL,"type":kind,"run_id":run.run_id,
                              "request_id":id,"step_id":step.step_id});
        let mail = direct(
            &run.agent_id,
            Kind::Ack,
            envelope.to_string(),
            Some(step.message_id),
            vec![],
        );
        let (tx, _) = protocol_mail(f.tx, &f.actor, f.request_id, mail).await?;
        f.tx = tx;
        let (epoch,until) = sqlx::query_as::<_,(i64,i64)>(
            "UPDATE workflow_steps s SET status='accepted',holder=$2,manual=$3,
                   lease_epoch=s.lease_epoch+1,attempts=s.attempts+1,progress=0,updated_at=clock_timestamp(),
                   lease_until=least(clock_timestamp()+interval '60 seconds',r.deadline,to_timestamp($4::bigint))
              FROM workflow_runs r WHERE s.request_id=$1 AND r.run_id=s.run_id AND r.status='running'
               AND least(r.deadline,to_timestamp($4::bigint))>clock_timestamp()
              RETURNING s.lease_epoch,floor(extract(epoch FROM s.lease_until))::bigint",
        ).bind(id).bind(f.session_id).bind(manual).bind(self.expires_at)
        .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::Conflict)?;
        record(&mut f.tx, run.run_id, Some(&step.step_id), kind).await?;
        f.finish(
            json!({"request_id":id,"status":"accepted","lease_epoch":epoch,"lease_until":until}),
        )
        .await
    }

    pub async fn act(mut self, id: Uuid, input: Action) -> Result<Value> {
        let (run, step) = self.request(id).await?;
        if input.owner_only()
            || (matches!(input, Action::Accept {}) && self.service.mode == "interactive")
        {
            self.f.require_owner().await?;
        }
        let target = format!("runtime/{}/requests/{id}", self.service.service_id);
        if let Some(old) = self
            .f
            .reserve("runtime_action", &target, &(self.f.session_id, &input))
            .await?
        {
            if old["status"] == "accepted"
                && (!step.live
                    || step.holder != Some(self.f.session_id)
                    || old["lease_epoch"] != step.lease_epoch
                    || run.status != "running")
            {
                return Err(Error::Conflict);
            }
            return self.f.finish(old).await;
        }
        let correction = matches!(input, Action::Correction { .. });
        if !step.before_deadline
            || !(run.status == "running"
                || (correction && matches!(run.status.as_str(), "ready" | "awaiting_approval")))
        {
            return Err(Error::Conflict);
        }
        if let Some(epoch) = input.epoch()
            && (step.lease_epoch != epoch || step.holder != Some(self.f.session_id) || !step.live)
        {
            return Err(Error::ClaimConflict);
        }
        match &input {
            Action::Accept {} | Action::Takeover {} => {
                return self
                    .accept(run, step, id, matches!(input, Action::Takeover {}))
                    .await;
            }
            Action::Progress { percent, .. } => {
                if !(1..100).contains(percent) || *percent <= step.progress {
                    return Err(Error::Invalid);
                }
                sqlx::query(
                    "UPDATE workflow_steps SET status='progress',progress=$2,updated_at=clock_timestamp()
                      WHERE request_id=$1 AND lease_until>clock_timestamp() RETURNING request_id",
                ).bind(id).bind(percent).fetch_optional(&mut *self.f.tx).await.map_err(db_error)?
                .ok_or(Error::ClaimConflict)?;
                record(&mut self.f.tx, run.run_id, Some(&step.step_id), "progress").await?;
                return self
                    .f
                    .finish(json!({"request_id":id,"status":"progress","percent":percent}))
                    .await;
            }
            Action::Correction { previous_id, .. }
                if step.status != "result" || step.response_id != Some(*previous_id) =>
            {
                return Err(Error::Stale);
            }
            Action::Decline { reason, .. }
                if reason.trim().is_empty() || reason.len() > 1024 || reason.contains('\0') =>
            {
                return Err(Error::Invalid);
            }
            _ => {}
        }

        let mut f = self.f;
        let mut envelope = json!({"protocol":PROTOCOL,"run_id":run.run_id,
            "request_id":id,"step_id":step.step_id});
        let mut refs = Vec::new();
        let (kind, status) = match &input {
            Action::Result {
                output, asset_refs, ..
            }
            | Action::Correction {
                output, asset_refs, ..
            } => {
                validate_fields(&self.service.output_schema, output)?;
                pins(asset_refs)?;
                refs.clone_from(asset_refs);
                envelope["output"] = output.clone();
                if let Action::Correction { previous_id, .. } = &input {
                    // Never strip evidence from an earlier result to distribute
                    // the same material after access to that evidence is lost.
                    let old = views::steps(&mut f.tx, run.run_id, Some(id))
                        .await?
                        .pop()
                        .ok_or(Error::NotFound)?;
                    let inherited: Vec<ant_application::AssetRef> =
                        serde_json::from_value(old["asset_refs"].clone())
                            .map_err(|_| Error::Unavailable)?;
                    for pin in inherited {
                        if !refs.contains(&pin) {
                            refs.push(pin);
                        }
                    }
                    pins(&refs)?;
                    envelope["previous_id"] = json!(previous_id);
                    ("correction", "result")
                } else {
                    ("result", "result")
                }
            }
            Action::Decline { reason, .. } => {
                envelope["reason"] = json!(reason);
                ("decline", "declined")
            }
            Action::Uncertain { .. } => ("uncertain", "uncertain"),
            _ => return Err(Error::Invalid),
        };
        envelope["type"] = json!(kind);
        let mail = direct(
            &run.agent_id,
            if status == "result" {
                Kind::Answer
            } else {
                Kind::Note
            },
            envelope.to_string(),
            Some(step.message_id),
            refs,
        );
        let (tx, message) = protocol_mail(f.tx, &f.actor, f.request_id, mail).await?;
        f.tx = tx;
        let response = (status != "uncertain").then_some(message);
        let usage = match input {
            Action::Result { usage, .. } => usage.map(sqlx::types::Json),
            _ => None,
        };
        // Waiting for a recipient's mailbox must not extend execution rights.
        // If the lease expired the pending message and outbox roll back too.
        sqlx::query(
            "UPDATE workflow_steps s SET status=$2,holder=NULL,lease_until=NULL,response_id=$3,
                   usage=coalesce($4,s.usage),updated_at=clock_timestamp(),
                   progress=CASE WHEN $2='result' THEN 100 ELSE s.progress END
              FROM workflow_runs r WHERE s.request_id=$1 AND r.run_id=s.run_id
               AND r.deadline>clock_timestamp() AND ($5 OR s.lease_until>clock_timestamp())
              RETURNING s.request_id",
        )
        .bind(id)
        .bind(status)
        .bind(response)
        .bind(usage)
        .bind(correction)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Conflict)?;
        record(&mut f.tx, run.run_id, Some(&step.step_id), kind).await?;
        converge(&mut f.tx, &run).await?;
        f.finish(json!({"request_id":id,"status":status,"result_id":response}))
            .await
    }
}
