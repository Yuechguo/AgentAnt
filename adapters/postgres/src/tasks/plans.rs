use super::*;
use sha2::{Digest, Sha256};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Handshake {
    scope: String,
    version: String,
    baseline: String,
    metric: String,
    limits: String,
    excludes: String,
}

pub async fn handshake(mut f: Flow, task: &str, data: Handshake) -> Result<Value> {
    participants(&mut f, task).await?;
    valid(
        [
            &data.scope,
            &data.version,
            &data.baseline,
            &data.metric,
            &data.limits,
            &data.excludes,
        ]
        .iter()
        .all(|s| text(s, 512)),
    )?;
    if let Some(old) = start(&mut f, task, "task_handshake", "handshakes", &data).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_handshakes (workspace_id,group_id,task_id,agent_id,membership_epoch,profile)
         VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(Json(&data)).execute(&mut *f.tx).await.map_err(db_error)?)?;
    f.finish(json!({"status":"introduced"})).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Acknowledge {
    peer: String,
    difference: String,
    constraints: String,
}

pub async fn acknowledge(mut f: Flow, task: &str, data: Acknowledge) -> Result<Value> {
    let members = participants(&mut f, task).await?;
    valid(
        valid_id(&data.peer)
            && text(&data.constraints, 1024)
            && matches!(
                data.difference.as_str(),
                "resolved" | "pending" | "incomparable"
            ),
    )?;
    if members.get(&data.peer).ok_or(Error::NotFound)? == &f.actor.owner_id {
        return Err(Error::Forbidden);
    }
    if let Some(old) = start(&mut f, task, "task_acknowledge", "handshake-acks", &data).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_acknowledgments (workspace_id,group_id,task_id,agent_id,peer,difference,constraints)
         SELECT $1,$2,$3,$4,$5,$6,$7 WHERE 2=(SELECT count(*) FROM task_handshakes
          WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND agent_id IN ($4,$5))
         ON CONFLICT (workspace_id,group_id,task_id,agent_id,peer)
         DO UPDATE SET difference=excluded.difference,constraints=excluded.constraints
           WHERE task_acknowledgments.difference<>'resolved'",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&a.agent_id).bind(&data.peer)
    .bind(&data.difference).bind(&data.constraints).execute(&mut *f.tx).await.map_err(db_error)?)?;
    f.finish(json!({"status":"acknowledged"})).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Objection {
    objection_id: String,
    action: String,
    reason: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Round {
    topic_id: String,
    expected_round: i32,
    proposal: String,
    #[serde(default)]
    evidence: Vec<AssetRef>,
    #[serde(default)]
    restart: bool,
    objection: Option<Objection>,
}

async fn aligned(f: &mut Flow, task: &str) -> Result<()> {
    let a = &f.actor;
    let ready: bool = sqlx::query_scalar(
        "WITH members AS (SELECT agent_id,owner_id FROM task_parties
           WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND participant)
         SELECT (SELECT count(DISTINCT owner_id) FROM members)>=2 AND NOT EXISTS (
             SELECT FROM members x CROSS JOIN members y WHERE x.owner_id<>y.owner_id AND NOT EXISTS (
                SELECT FROM task_acknowledgments h WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
                  AND h.agent_id=x.agent_id AND h.peer=y.agent_id AND h.difference='resolved'))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).fetch_one(&mut *f.tx).await.map_err(db_error)?;
    if !ready {
        return Err(Error::Conflict);
    }
    Ok(())
}

async fn dispute(
    f: &mut Flow,
    task: &str,
    topic: &str,
    turn: i32,
    event: &Objection,
) -> Result<()> {
    let a = &f.actor;
    let sql = if event.action == "open" {
        "INSERT INTO task_objections (workspace_id,group_id,task_id,topic_id,objection_id,raised_by,last_round,resolved)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT DO NOTHING"
    } else {
        "UPDATE task_objections SET last_round=$7,resolved=$8 WHERE workspace_id=$1 AND group_id=$2
           AND task_id=$3 AND topic_id=$4 AND objection_id=$5 AND raised_by=$6 AND resolved<>$8"
    };
    one(sqlx::query(sql)
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .bind(topic)
        .bind(&event.objection_id)
        .bind(&a.agent_id)
        .bind(turn)
        .bind(event.action == "resolve")
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?)
}

// An untouched invitation can be unblocked by a new agreement. Anything
// already executed remains fenced for explicit, independently checked recovery.
async fn pause_dependents(f: &mut Flow, task: &str, topic: &str) -> Result<()> {
    let a = &f.actor;
    sqlx::query(
        "UPDATE items i SET
            plan_hold=plan_hold OR (suspended_at IS NULL AND assignee_id IS NULL AND result_id IS NULL),
            pause_reason=CASE WHEN suspended_at IS NULL THEN 'topic_reopened' ELSE pause_reason END,
            suspended_at=coalesce(suspended_at,clock_timestamp()),item_version=item_version+1,
            assignment_epoch=assignment_epoch+CASE WHEN assignee_id IS NOT NULL AND suspended_at IS NULL THEN 1 ELSE 0 END,
            pending_id=NULL
          WHERE i.workspace_id=$1 AND i.group_id=$2 AND i.task_id=$3 AND NOT accepted
            AND (i.topic_id=$4 OR EXISTS (
                SELECT FROM task_dependencies d JOIN items j ON (j.workspace_id,j.group_id,j.task_id,j.item_id)
                    =(d.workspace_id,d.group_id,d.task_id,d.requires_id)
                 WHERE d.workspace_id=$1 AND d.group_id=$2 AND d.task_id=$3 AND d.item_id=i.item_id AND j.topic_id=$4))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(topic)
    .execute(&mut *f.tx).await.map_err(db_error)?;
    Ok(())
}

pub async fn round(mut f: Flow, task: &str, data: Round) -> Result<Value> {
    let readers: Vec<_> = participants(&mut f, task).await?.into_keys().collect();
    let topic = &data.topic_id;
    valid(valid_id(topic) && data.expected_round >= 0 && text(&data.proposal, 2048))?;
    if let Some(e) = &data.objection {
        valid(
            !data.restart
                && valid_id(&e.objection_id)
                && text(&e.reason, 1024)
                && matches!(e.action.as_str(), "open" | "resolve" | "reopen"),
        )?;
    }
    check_evidence(&mut f, task, &data.evidence, &readers).await?;
    if let Some(old) = start(&mut f, task, "task_round", "rounds", &data).await? {
        return f.finish(old).await;
    }
    aligned(&mut f, task).await?;
    let a = &f.actor;
    if data.expected_round == 0 {
        sqlx::query(
            "INSERT INTO task_topics (workspace_id,group_id,task_id,topic_id)
             SELECT $1,$2,$3,$4 WHERE (SELECT count(*) FROM task_topics
               WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3)<16 ON CONFLICT DO NOTHING",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .bind(topic)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
    }
    let (number, status, previous): (i32,String,Option<String>) = sqlx::query_as(
        "SELECT h.round_no,h.status,CASE WHEN r.objection IS NULL AND NOT r.restart THEN m.owner_id END
           FROM task_topics h LEFT JOIN task_rounds r USING (workspace_id,group_id,task_id,topic_id,round_no)
           LEFT JOIN task_parties m USING (workspace_id,group_id,task_id,agent_id,membership_epoch)
          WHERE h.workspace_id=$1 AND h.group_id=$2 AND h.task_id=$3 AND h.topic_id=$4",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(topic)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?
    .ok_or(if data.expected_round==0 { Error::Limited } else { Error::Stale })?;
    if number != data.expected_round {
        return Err(Error::Stale);
    }
    if number >= 64 {
        return Err(Error::Limited);
    }
    if status != "draft" {
        if !data.restart
            && data
                .objection
                .as_ref()
                .is_none_or(|e| e.action == "resolve")
        {
            return Err(Error::Conflict);
        }
        pause_dependents(&mut f, task, topic).await?;
    } else if data.restart {
        return Err(Error::Conflict);
    }
    packet(&mut f, task, &data.evidence, &readers).await?;
    let turn = number + 1;
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_rounds (workspace_id,group_id,task_id,topic_id,round_no,agent_id,membership_epoch,
                                  proposal,packet_id,objection,restart) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(topic).bind(turn)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(&data.proposal).bind(f.request_id)
    .bind(data.objection.as_ref().map(Json)).bind(data.restart)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    if let Some(event) = &data.objection {
        dispute(&mut f, task, topic, turn, event).await?;
    }
    let a = &f.actor;
    let open: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM task_objections WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3
           AND topic_id=$4 AND NOT resolved)",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(topic)
    .fetch_one(&mut *f.tx).await.map_err(db_error)?;
    let current = (!data.restart && data.objection.is_none()).then_some(a.owner_id.as_str());
    let converged = ant_tasks::converged(open, previous.as_deref(), current);
    one(sqlx::query(
        "UPDATE task_topics SET round_no=$5,converged=$6,status='draft'
          WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND topic_id=$4",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(topic)
    .bind(turn)
    .bind(converged)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?)?;
    let id = f.request_id;
    f.finish(json!({"topic_id":topic,"round_no":turn,"converged":converged,"packet_id":id}))
        .await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Criteria {
    metric: String,
    baseline: String,
    verify: String,
    success: String,
    failure: String,
    invalid: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    topic_id: String,
    plan_rev: String,
    previous_rev: Option<String>,
    expected_round: i32,
    body: String,
    criteria: Criteria,
    responsible: Vec<String>,
    reviewers: Vec<String>,
    #[serde(default)]
    deputies: Vec<String>,
    legacy_md5: Option<String>,
}

pub async fn plan(mut f: Flow, task: &str, data: Plan) -> Result<Value> {
    let members = participants(&mut f, task).await?;
    let c = &data.criteria;
    valid(
        valid_id(&data.topic_id)
            && valid_id(&data.plan_rev)
            && data.previous_rev.as_deref().is_none_or(valid_id)
            && data.expected_round >= 2
            && text(&data.body, 8192)
            && [
                &c.metric,
                &c.baseline,
                &c.verify,
                &c.success,
                &c.failure,
                &c.invalid,
            ]
            .iter()
            .all(|s| text(s, 512))
            && data
                .legacy_md5
                .as_ref()
                .is_none_or(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()))
            && ids(&data.responsible)
            && ids(&data.reviewers)
            && ids(&data.deputies)
            && !data.responsible.is_empty()
            && !data.reviewers.is_empty(),
    )?;
    if !data
        .responsible
        .iter()
        .chain(&data.reviewers)
        .chain(&data.deputies)
        .all(|id| members.contains_key(id))
    {
        return Err(Error::NotFound);
    }
    valid(
        data.responsible
            .iter()
            .all(|worker| data.reviewers.iter().any(|r| members[r] != members[worker])),
    )?;
    if let Some(old) = start(&mut f, task, "revise_plan", "plans", &data).await? {
        return f.finish(old).await;
    }
    aligned(&mut f, task).await?;
    let a = &f.actor;
    let ready: bool = sqlx::query_scalar(
        "SELECT status='draft' AND converged FROM task_topics WHERE workspace_id=$1 AND group_id=$2
           AND task_id=$3 AND topic_id=$4 AND round_no=$5 AND plan_rev IS NOT DISTINCT FROM $6",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&data.topic_id)
    .bind(data.expected_round)
    .bind(&data.previous_rev)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Stale)?;
    if !ready {
        return Err(Error::Conflict);
    }
    let digest = format!("{:x}", Sha256::digest(data.body.as_bytes()));
    one(sqlx::query(
        "INSERT INTO plan_revisions (workspace_id,group_id,task_id,topic_id,plan_rev,previous_rev,author,
            author_epoch,round_no,body,digest,legacy_md5,criteria,responsible,reviewers,deputies)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15,$16) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.topic_id).bind(&data.plan_rev)
    .bind(&data.previous_rev).bind(&a.agent_id).bind(a.membership_epoch).bind(data.expected_round)
    .bind(&data.body).bind(&digest).bind(&data.legacy_md5).bind(Json(&data.criteria))
    .bind(&data.responsible).bind(&data.reviewers).bind(&data.deputies)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    one(sqlx::query(
        "UPDATE task_topics SET plan_rev=$5,status='pending' WHERE workspace_id=$1 AND group_id=$2
           AND task_id=$3 AND topic_id=$4",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&data.topic_id)
    .bind(&data.plan_rev)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?)?;
    f.finish(json!({"topic_id":data.topic_id,"plan_rev":data.plan_rev,"digest":digest,"status":"pending"})).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agreement {
    topic_id: String,
    plan_rev: String,
    digest: String,
    decision: String,
}

pub async fn agree(mut f: Flow, task: &str, data: Agreement) -> Result<Value> {
    let members = participants(&mut f, task).await?;
    f.require_owner().await?;
    valid(
        valid_id(&data.topic_id)
            && valid_id(&data.plan_rev)
            && data.decision == "AGREE"
            && data.digest.len() == 64
            && data.digest.bytes().all(|b| b.is_ascii_hexdigit()),
    )?;
    if let Some(old) = start(&mut f, task, "agree_plan", "agreements", &data).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    let signers: Vec<String> = sqlx::query_scalar(
        "SELECT p.responsible||p.reviewers||p.deputies FROM task_topics h JOIN plan_revisions p
            USING (workspace_id,group_id,task_id,topic_id,plan_rev)
          WHERE h.workspace_id=$1 AND h.group_id=$2 AND h.task_id=$3 AND h.topic_id=$4
            AND h.plan_rev=$5 AND p.digest=$6 AND h.status='pending' AND h.converged",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&data.topic_id)
    .bind(&data.plan_rev)
    .bind(&data.digest)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Stale)?;
    if !signers.contains(&a.agent_id) {
        return Err(Error::Forbidden);
    }
    if !signers.iter().all(|s| members.contains_key(s)) {
        return Err(Error::Conflict);
    }
    one(sqlx::query(
        "INSERT INTO agreements (workspace_id,group_id,task_id,topic_id,plan_rev,digest,owner_id,agent_id,membership_epoch)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.topic_id).bind(&data.plan_rev)
    .bind(&data.digest).bind(&a.owner_id).bind(&a.agent_id).bind(a.membership_epoch)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    let confirmed: Vec<String> = sqlx::query_scalar(
        "SELECT c.owner_id FROM agreements c JOIN task_parties m
           USING (workspace_id,group_id,task_id,agent_id,membership_epoch,owner_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.task_id=$3 AND c.topic_id=$4 AND c.plan_rev=$5
            AND m.participant",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.topic_id).bind(&data.plan_rev)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    let complete = signers.iter().all(|s| confirmed.contains(&members[s]));
    if complete {
        one(sqlx::query(
            "UPDATE task_topics SET status='agreed' WHERE workspace_id=$1 AND group_id=$2
               AND task_id=$3 AND topic_id=$4 AND plan_rev=$5 AND status='pending'",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(task)
        .bind(&data.topic_id)
        .bind(&data.plan_rev)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?)?;
        sqlx::query(
            "UPDATE items SET plan_rev=$5,item_version=item_version+1 WHERE workspace_id=$1 AND group_id=$2
               AND task_id=$3 AND topic_id=$4 AND NOT accepted AND plan_rev<>$5",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.topic_id).bind(&data.plan_rev)
        .execute(&mut *f.tx).await.map_err(db_error)?;
        sqlx::query(
            "UPDATE items i SET plan_hold=false,pause_reason=NULL,suspended_at=NULL,item_version=i.item_version+1
               FROM task_work w WHERE (w.workspace_id,w.group_id,w.task_id,w.item_id)
                                     =(i.workspace_id,i.group_id,i.task_id,i.item_id)
                AND i.workspace_id=$1 AND i.group_id=$2 AND i.task_id=$3 AND w.plan_hold AND w.plans_ready",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(task)
        .execute(&mut *f.tx).await.map_err(db_error)?;
    }
    f.finish(json!({"topic_id":data.topic_id,"plan_rev":data.plan_rev,"status":if complete {"agreed"} else {"pending"}})).await
}
