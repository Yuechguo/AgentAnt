use super::*;
use ant_tasks::{Action, Finding, Item, Rejection, State};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateItem {
    item_id: String,
    topic_id: String,
    plan_rev: String,
    brief: String,
    candidates: Option<Vec<String>>,
    #[serde(default)]
    depends_on: Vec<String>,
}

pub async fn create_item(mut f: Flow, task: &str, data: CreateItem) -> Result<Value> {
    let members = participants(&mut f, task).await?;
    valid(
        valid_id(&data.item_id)
            && valid_id(&data.topic_id)
            && valid_id(&data.plan_rev)
            && text(&data.brief, 1024)
            && ids(&data.depends_on)
            && !data.depends_on.contains(&data.item_id)
            && data
                .candidates
                .as_ref()
                .is_none_or(|v| !v.is_empty() && ids(v)),
    )?;
    if let Some(old) = start(&mut f, task, "create_item", "items", &data).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    let (responsible, allowed, count): (Vec<String>,bool,i64) = sqlx::query_as(
        "SELECT p.responsible, $6=t.lead_id OR $6=ANY(p.responsible) OR $6=ANY(p.deputies),
                (SELECT count(*) FROM items WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3)
           FROM task_topics h JOIN plan_revisions p USING (workspace_id,group_id,task_id,topic_id,plan_rev)
           JOIN tasks t USING (workspace_id,group_id,task_id)
          WHERE h.workspace_id=$1 AND h.group_id=$2 AND h.task_id=$3 AND h.topic_id=$4
            AND h.plan_rev=$5 AND h.status='agreed'",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.topic_id).bind(&data.plan_rev)
    .bind(&a.agent_id).fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::Stale)?;
    if !allowed {
        return Err(Error::Forbidden);
    }
    if count >= 128 {
        return Err(Error::Limited);
    }
    if data.candidates.as_ref().is_some_and(|c| {
        c.iter()
            .any(|id| !responsible.contains(id) || !members.contains_key(id))
    }) {
        return Err(Error::Forbidden);
    }
    let ready: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM task_work WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
           AND item_id=ANY($4) AND plans_ready",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&data.depends_on)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if ready != data.depends_on.len() as i64 {
        return Err(Error::Conflict);
    }
    one(sqlx::query(
        "INSERT INTO items (workspace_id,group_id,task_id,item_id,topic_id,plan_rev,brief,candidates)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.item_id).bind(&data.topic_id)
    .bind(&data.plan_rev).bind(&data.brief).bind(&data.candidates)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    // Edges can only point to existing items. Their closure is immutable and
    // acyclic; a suppressed edge must roll back creation of the item itself.
    let complete: bool = sqlx::query_scalar(
        "WITH deps AS (
            SELECT unnest($5::text[]) AS id UNION SELECT requires_id FROM task_dependencies
             WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND item_id=ANY($5)
         ), added AS (
            INSERT INTO task_dependencies (workspace_id,group_id,task_id,item_id,requires_id,direct)
            SELECT $1,$2,$3,$4,id,id=ANY($5) FROM deps RETURNING requires_id
         ) SELECT (SELECT count(*) FROM deps)=(SELECT count(*) FROM added)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&data.item_id)
    .bind(&data.depends_on)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if !complete {
        return Err(Error::Unavailable);
    }
    f.finish(
        json!({"item_id":data.item_id,"item_version":1,"assignment_epoch":0,"status":"available"}),
    )
    .await
}

fn rejected(reason: Rejection) -> Error {
    match reason {
        Rejection::Stale => Error::Stale,
        Rejection::NotIndependent => Error::Forbidden,
        Rejection::Conflict | Rejection::UnresolvedEffects => Error::Conflict,
    }
}

#[derive(sqlx::FromRow)]
struct Work {
    item_id: String,
    item_version: i64,
    assignment_epoch: i64,
    state: String,
    assignee_id: Option<String>,
    assignee_epoch: Option<i64>,
    plan_rev: String,
    plans_ready: bool,
    dependencies_visible: bool,
    can_claim: bool,
    plan_hold: bool,
    lead_id: String,
    reviewers: Vec<String>,
    deputies: Vec<String>,
    pending_id: Option<Uuid>,
    result_id: Option<Uuid>,
    pause_reason: Option<String>,
}

impl Work {
    async fn lock(f: &mut Flow, task: &str, id: &str) -> Result<Self> {
        let a = &f.actor;
        sqlx::query_as(
            "SELECT w.* FROM task_work_for_reader w JOIN items i USING (workspace_id,group_id,task_id,item_id)
              WHERE w.workspace_id=$1 AND w.group_id=$2 AND w.task_id=$3 AND w.item_id=$4
                AND w.agent_id=$5 AND w.membership_epoch=$6 FOR UPDATE OF i",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(id)
        .bind(&a.agent_id).bind(a.membership_epoch)
        .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)
    }

    fn assigned(&self, a: &Principal) -> bool {
        self.assignee_id.as_ref() == Some(&a.agent_id)
            && self.assignee_epoch == Some(a.membership_epoch)
    }

    fn lead(&self, a: &Principal) -> bool {
        self.lead_id == a.agent_id || self.deputies.contains(&a.agent_id)
    }

    fn step(&self, version: i64, epoch: i64, action: Action) -> Result<Item> {
        valid(version > 0 && epoch >= 0)?;
        let state = match self.state.as_str() {
            "available" => State::Available,
            "claimed" => State::Claimed,
            "submitted" => State::Submitted,
            "accepted" => State::Accepted,
            "suspended" => State::Suspended,
            "reassignment_pending" => State::ReassignmentPending,
            _ => return Err(Error::Unavailable),
        };
        Item {
            state,
            version: self.item_version,
            assignment_epoch: self.assignment_epoch,
        }
        .transition(version, epoch, action)
        .map_err(rejected)
    }

    async fn save(self, f: &mut Flow, task: &str, next: Item) -> Result<Value> {
        let a = &f.actor;
        let status = match next.state {
            State::Available => "available",
            State::Claimed => "claimed",
            State::Submitted => "submitted",
            State::Accepted => "accepted",
            State::Suspended => "suspended",
            State::ReassignmentPending => "reassignment_pending",
        };
        let clear = matches!(next.state, State::Available | State::Accepted)
            || (self.state == "reassignment_pending" && next.state == State::Submitted);
        let paused = matches!(next.state, State::Suspended | State::ReassignmentPending);
        let done = sqlx::query(
            "UPDATE items SET item_version=$7,assignment_epoch=$8,
                 assignee_id=CASE WHEN $9 THEN NULL ELSE assignee_id END,
                 assignee_epoch=CASE WHEN $9 THEN NULL ELSE assignee_epoch END,
                 suspended_at=CASE WHEN $10 THEN coalesce(suspended_at,clock_timestamp()) END,
                 pause_reason=CASE WHEN $10 THEN $11 END,plan_hold=false,
                 pending_id=$12,result_id=$13,accepted=$14
              WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND item_id=$4
                AND item_version=$5 AND assignment_epoch=$6",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .bind(&self.item_id)
        .bind(self.item_version)
        .bind(self.assignment_epoch)
        .bind(next.version)
        .bind(next.assignment_epoch)
        .bind(clear)
        .bind(paused)
        .bind(self.pause_reason)
        .bind(self.pending_id)
        .bind(self.result_id)
        .bind(next.state == State::Accepted)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
        if done.rows_affected() != 1 {
            return Err(Error::Stale);
        }
        Ok(
            json!({"item_id":self.item_id,"item_version":next.version,"assignment_epoch":next.assignment_epoch,"status":status}),
        )
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Release {
    item_version: i64,
    assignment_epoch: i64,
}

pub async fn release(mut f: Flow, task: &str, item: &str, data: Release) -> Result<Value> {
    participants(&mut f, task).await?;
    valid(valid_id(item))?;
    if let Some(old) = start(
        &mut f,
        task,
        "release_item",
        &format!("items/{item}/release"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let work = Work::lock(&mut f, task, item).await?;
    let next = work.step(data.item_version, data.assignment_epoch, Action::Release)?;
    if !work.assigned(&f.actor) {
        return Err(Error::Forbidden);
    }
    let receipt = work.save(&mut f, task, next).await?;
    f.finish(receipt).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Suspend {
    item_version: i64,
    assignment_epoch: i64,
    reason: String,
}

pub async fn suspend(mut f: Flow, task: &str, item: &str, data: Suspend) -> Result<Value> {
    participants(&mut f, task).await?;
    f.require_owner().await?;
    valid(valid_id(item) && text(&data.reason, 1024))?;
    if let Some(old) = start(
        &mut f,
        task,
        "suspend_item",
        &format!("items/{item}/suspend"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let mut work = Work::lock(&mut f, task, item).await?;
    if !work.lead(&f.actor) && !work.assigned(&f.actor) {
        return Err(Error::Forbidden);
    }
    let next = work.step(data.item_version, data.assignment_epoch, Action::Suspend)?;
    work.pause_reason = Some(data.reason);
    let receipt = work.save(&mut f, task, next).await?;
    f.finish(receipt).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Observation {
    original_version: String,
    finding: String,
    conditions: String,
}

async fn record_result(f: &mut Flow, task: &str, work: &Work, record: &Observation) -> Result<()> {
    valid(
        valid_id(&record.original_version)
            && text(&record.finding, 4096)
            && text(&record.conditions, 1024),
    )?;
    let a = &f.actor;
    let executor = work.assignee_id.as_ref().ok_or(Error::Conflict)?;
    one(sqlx::query(
        "INSERT INTO task_results (workspace_id,group_id,task_id,item_id,result_id,plan_rev,item_version,
             assignment_epoch,agent_id,membership_epoch,executor_id,original_version,finding,conditions)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14
          WHERE (SELECT count(*) FROM task_results WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3)<256",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&work.item_id).bind(f.request_id)
    .bind(&work.plan_rev).bind(work.item_version).bind(work.assignment_epoch)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(executor)
    .bind(&record.original_version).bind(&record.finding).bind(&record.conditions)
    .execute(&mut *f.tx).await.map_err(db_error)?)
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Submit {
    item_id: String,
    item_version: i64,
    assignment_epoch: i64,
    plan_rev: String,
    result: Observation,
    evidence: Vec<AssetRef>,
}

pub async fn submit(mut f: Flow, task: &str, data: Submit) -> Result<Value> {
    let readers: Vec<_> = participants(&mut f, task).await?.into_keys().collect();
    valid(valid_id(&data.item_id) && valid_id(&data.plan_rev) && !data.evidence.is_empty())?;
    check_evidence(&mut f, task, &data.evidence, &readers).await?;
    if let Some(old) = start(&mut f, task, "submit_result", "results", &data).await? {
        return f.finish(old).await;
    }
    let mut work = Work::lock(&mut f, task, &data.item_id).await?;
    let next = work.step(data.item_version, data.assignment_epoch, Action::Submit)?;
    if !work.assigned(&f.actor) {
        return Err(Error::Forbidden);
    }
    if !work.plans_ready || !work.dependencies_visible || work.plan_rev != data.plan_rev {
        return Err(Error::Stale);
    }
    if !work.can_claim {
        return Err(Error::NotFound);
    }
    packet(&mut f, task, &data.evidence, &readers).await?;
    record_result(&mut f, task, &work, &data.result).await?;
    work.result_id = Some(f.request_id);
    let mut receipt = work.save(&mut f, task, next).await?;
    receipt["packet_id"] = json!(f.request_id);
    receipt["result_id"] = json!(f.request_id);
    f.finish(receipt).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    item_version: i64,
    assignment_epoch: i64,
    accept: bool,
    verification: String,
    reason: String,
    skip_reason: Option<String>,
}

pub async fn review(mut f: Flow, task: &str, id: &str, data: Review) -> Result<Value> {
    participants(&mut f, task).await?;
    f.require_owner().await?;
    let result_id = Uuid::parse_str(id).map_err(|_| Error::Invalid)?;
    valid(
        text(&data.reason, 2048)
            && matches!(
                data.verification.as_str(),
                "referenced" | "inspected" | "reproduced"
            )
            && data.skip_reason.as_ref().is_none_or(|s| text(s, 512))
            && (!data.accept || (data.verification != "referenced" && data.skip_reason.is_some())),
    )?;
    require_packet(&mut f, task, result_id).await?;
    let a = &f.actor;
    let (item, independent): (String, bool) = sqlx::query_as(
        "SELECT item_id,NOT EXISTS (SELECT FROM agents a WHERE a.workspace_id=$1 AND a.owner_id=$5
           AND a.agent_id IN (r.agent_id,r.executor_id)) FROM task_results r
          WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.task_id=$3 AND r.result_id=$4",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(result_id)
    .bind(&a.owner_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if !independent {
        return Err(Error::Forbidden);
    }
    if let Some(old) = start(
        &mut f,
        task,
        "review_result",
        &format!("results/{result_id}/reviews"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let mut work = Work::lock(&mut f, task, &item).await?;
    if !work.reviewers.contains(&f.actor.agent_id) {
        return Err(Error::Forbidden);
    }
    if !work.plans_ready
        || (data.accept && !work.dependencies_visible)
        || work.result_id != Some(result_id)
    {
        return Err(Error::Stale);
    }
    let action = if work.assignee_id.is_some() {
        Action::Review {
            independent,
            accept: data.accept,
        }
    } else {
        Action::ReviewTransferred {
            independent,
            accept: data.accept,
        }
    };
    let next = work.step(data.item_version, data.assignment_epoch, action)?;
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_result_reviews (workspace_id,group_id,task_id,result_id,agent_id,membership_epoch,
                                         accept,verification,reason,skip_reason)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(result_id)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(data.accept).bind(&data.verification)
    .bind(&data.reason).bind(&data.skip_reason).execute(&mut *f.tx).await.map_err(db_error)?)?;
    if !data.accept {
        work.result_id = None;
        work.pause_reason = Some("transferred_result_rejected".into());
    }
    let mut receipt = work.save(&mut f, task, next).await?;
    receipt["result_id"] = json!(result_id);
    receipt["review_mode"] = json!("ordinary");
    f.finish(receipt).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reassignment {
    item_version: i64,
    assignment_epoch: i64,
    reason: String,
    checked_work: String,
    external_ids: Vec<String>,
    evidence: Vec<AssetRef>,
    outcome: String,
    observed_result: Option<Observation>,
}

pub async fn reassign(mut f: Flow, task: &str, item: &str, data: Reassignment) -> Result<Value> {
    let readers: Vec<_> = participants(&mut f, task).await?.into_keys().collect();
    f.require_owner().await?;
    valid(
        valid_id(item)
            && text(&data.reason, 1024)
            && text(&data.checked_work, 2048)
            && ids(&data.external_ids)
            && matches!(
                data.outcome.as_str(),
                "unknown" | "completed" | "safe_to_resume"
            )
            && (data.observed_result.is_none()
                || (data.outcome == "completed" && !data.evidence.is_empty())),
    )?;
    check_evidence(&mut f, task, &data.evidence, &readers).await?;
    if let Some(old) = start(
        &mut f,
        task,
        "reassign_item",
        &format!("items/{item}/reassignment"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let mut work = Work::lock(&mut f, task, item).await?;
    if !work.lead(&f.actor) {
        return Err(Error::Forbidden);
    }
    if work.plan_hold {
        return Err(Error::Conflict);
    }
    let action = if let Some(pending) = work.pending_id {
        // A fresh, signed check may resolve an unknown external effect. It
        // cannot overwrite or discard a previously documented result.
        require_packet(&mut f, task, pending).await?;
        Action::UpdateReconciliation
    } else {
        Action::RequestReassignment
    };
    let next = work.step(data.item_version, data.assignment_epoch, action)?;
    if let Some(id) = work.result_id {
        require_packet(&mut f, task, id).await?;
        if data.observed_result.is_some() || data.outcome == "safe_to_resume" {
            return Err(Error::Conflict);
        }
    }
    packet(&mut f, task, &data.evidence, &readers).await?;
    if let Some(observed) = &data.observed_result {
        record_result(&mut f, task, &work, observed).await?;
        work.result_id = Some(f.request_id);
    }
    if work.result_id.is_none() && data.outcome == "completed" {
        return Err(Error::Conflict);
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_reassignments (workspace_id,group_id,task_id,item_id,request_id,item_version,assignment_epoch,
              agent_id,membership_epoch,previous_agent,reason,checked_work,external_ids,outcome,result_id,pause_reason)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,coalesce($16,'membership_revoked')
          WHERE (SELECT count(*) FROM task_reassignments WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3)<256",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(item).bind(f.request_id)
    .bind(work.item_version).bind(work.assignment_epoch).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&work.assignee_id).bind(&data.reason).bind(&data.checked_work).bind(&data.external_ids)
    .bind(&data.outcome).bind(work.result_id).bind(&work.pause_reason)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    work.pending_id = Some(f.request_id);
    let result_id = work.result_id;
    let mut receipt = work.save(&mut f, task, next).await?;
    receipt["handoff_id"] = json!(f.request_id);
    receipt["packet_id"] = json!(f.request_id);
    if let Some(id) = result_id {
        receipt["result_id"] = json!(id);
    }
    f.finish(receipt).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ForceRelease {
    item_version: i64,
    assignment_epoch: i64,
    handoff_id: Uuid,
    reason: String,
}

pub async fn force_release(
    mut f: Flow,
    task: &str,
    item: &str,
    data: ForceRelease,
) -> Result<Value> {
    participants(&mut f, task).await?;
    f.require_owner().await?;
    valid(valid_id(item) && text(&data.reason, 2048))?;
    require_packet(&mut f, task, data.handoff_id).await?;
    let a = &f.actor;
    let (outcome,result_id,independent): (String,Option<Uuid>,bool) = sqlx::query_as(
        "SELECT h.outcome,h.result_id,NOT EXISTS (SELECT FROM agents a WHERE a.workspace_id=$1
              AND a.owner_id=$6 AND a.agent_id IN (h.agent_id,h.previous_agent))
           FROM task_reassignments h WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND item_id=$4 AND request_id=$5",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(item).bind(data.handoff_id).bind(&a.owner_id)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    if let Some(id) = result_id {
        require_packet(&mut f, task, id).await?;
    }
    if !independent {
        return Err(Error::Forbidden);
    }
    if let Some(old) = start(
        &mut f,
        task,
        "force_release",
        &format!("items/{item}/force-release"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let mut work = Work::lock(&mut f, task, item).await?;
    if !work.reviewers.contains(&f.actor.agent_id) {
        return Err(Error::Forbidden);
    }
    if work.pending_id != Some(data.handoff_id) || result_id != work.result_id {
        return Err(Error::Stale);
    }
    if !work.plans_ready {
        return Err(Error::Conflict);
    }
    let finding = match outcome.as_str() {
        "safe_to_resume" => Finding::SafeToResume,
        "completed" => Finding::Completed,
        _ => Finding::Unknown,
    };
    let action = finding
        .disposition(independent, result_id.is_some())
        .map_err(rejected)?;
    let next = work.step(data.item_version, data.assignment_epoch, action)?;
    let a = &f.actor;
    one(sqlx::query(
        "UPDATE task_reassignments SET reviewer=$6,decision=$7 WHERE workspace_id=$1 AND group_id=$2
            AND task_id=$3 AND item_id=$4 AND request_id=$5 AND reviewer IS NULL",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(item).bind(data.handoff_id)
    .bind(&a.agent_id).bind(&data.reason).execute(&mut *f.tx).await.map_err(db_error)?)?;
    work.pending_id = None;
    let mut receipt = work.save(&mut f, task, next).await?;
    receipt["handoff_id"] = json!(data.handoff_id);
    if let Some(id) = result_id {
        receipt["result_id"] = json!(id);
    }
    f.finish(receipt).await
}
