//! A room contains only its question, criteria and selected evidence. Ordinary
//! sessions have no attestation of a clean runtime: never advertise blind review.
use super::*;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Consultation {
    consultation_id: String,
    question: String,
    criteria: String,
    reviewers: Vec<String>,
    evidence: Vec<AssetRef>,
    deadline_seconds: i32,
}

pub async fn consult(mut f: Flow, task: &str, data: Consultation) -> Result<Value> {
    let members = participants(&mut f, task).await?;
    valid(
        valid_id(&data.consultation_id)
            && text(&data.question, 2048)
            && text(&data.criteria, 1024)
            && ids(&data.reviewers)
            && data.reviewers.len() >= 2
            && (60..=604800).contains(&data.deadline_seconds),
    )?;
    let owners = data
        .reviewers
        .iter()
        .map(|s| members.get(s).ok_or(Error::NotFound))
        .collect::<Result<BTreeSet<_>>>()?;
    valid(owners.len() == data.reviewers.len())?;
    let mut readers = data.reviewers.clone();
    if !readers.contains(&f.actor.agent_id) {
        readers.push(f.actor.agent_id.clone());
    }
    check_evidence(&mut f, task, &data.evidence, &readers).await?;
    if let Some(old) = start(&mut f, task, "create_consultation", "consultations", &data).await? {
        return f.finish(old).await;
    }
    packet(&mut f, task, &data.evidence, &readers).await?;
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_consultations (workspace_id,group_id,task_id,consultation_id,agent_id,membership_epoch,
                  packet_id,question,criteria,reviewers,deadline)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,clock_timestamp()+make_interval(secs=>$11::integer)
          WHERE (SELECT count(*) FROM task_consultations WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3)<32
         ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&data.consultation_id).bind(&a.agent_id)
    .bind(a.membership_epoch).bind(f.request_id).bind(&data.question).bind(&data.criteria)
    .bind(&data.reviewers).bind(data.deadline_seconds).execute(&mut *f.tx).await.map_err(db_error)?)?;
    let packet_id = f.request_id;
    f.finish(
        json!({"status":"sealed","consultation_id":data.consultation_id,
        "packet_id":packet_id,"review_mode":"ordinary"}),
    )
    .await
}

#[derive(sqlx::FromRow)]
struct Access {
    reviewer: bool,
    creator: bool,
    refs: Json<Vec<AssetRef>>,
}

async fn access(f: &mut Flow, task: &str, id: &str) -> Result<Access> {
    valid(valid_id(task) && valid_id(id))?;
    f.require_task(task).await?;
    let a = &f.actor;
    sqlx::query_as(
        "SELECT $5=ANY(c.reviewers) AS reviewer,c.agent_id=$5 AS creator,p.refs
           FROM task_consultation_phase c JOIN readable_task_packets p USING (workspace_id,group_id,task_id,packet_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.task_id=$3 AND c.consultation_id=$4
            AND p.agent_id=$5 AND p.membership_epoch=$6 AND (c.agent_id=$5 OR $5=ANY(c.reviewers))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)
}

pub async fn consultation(mut f: Flow, task: &str, id: &str) -> Result<Value> {
    access(&mut f, task, id).await?;
    let a = &f.actor;
    // One statement clock/snapshot is shared by the phase and the protected
    // view. There are no per-author progress hints, not even for the creator.
    let value: Value = sqlx::query_scalar(
        "SELECT jsonb_build_object('consultation_id',c.consultation_id,'question',c.question,
               'criteria',c.criteria,'evidence',p.refs,'review_mode','ordinary',
               'deadline',ceil(extract(epoch FROM c.deadline))::bigint,
               'phase',CASE WHEN NOT c.revealed THEN 'sealed' WHEN c.decision IS NULL THEN 'revealed' ELSE 'decided' END,
               'opinions',ARRAY(SELECT o.opinion||jsonb_build_object('agent_id',o.agent_id)
                  FROM revealed_task_opinions o WHERE c.revealed AND o.workspace_id=$1 AND o.group_id=$2
                    AND o.task_id=$3 AND o.consultation_id=$4 ORDER BY o.agent_id),
               'critiques',ARRAY(SELECT jsonb_build_object('agent_id',q.agent_id,'target',q.target,'critique',q.critique)
                  FROM task_critiques q WHERE c.revealed AND q.workspace_id=$1 AND q.group_id=$2
                    AND q.task_id=$3 AND q.consultation_id=$4 ORDER BY q.agent_id,q.target),
               'decision',CASE WHEN c.revealed THEN c.decision END)
           FROM task_consultation_phase c JOIN readable_task_packets p USING (workspace_id,group_id,task_id,packet_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.task_id=$3 AND c.consultation_id=$4
            AND p.agent_id=$5 AND p.membership_epoch=$6 AND (c.agent_id=$5 OR $5=ANY(c.reviewers))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    f.finish(value).await
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum Opinion {
    Decline {},
    Advise {
        suggestion: String,
        evidence: Vec<AssetRef>,
        failure_conditions: String,
        retry_when: String,
        confidence: u8,
        validation_cost: String,
    },
}

pub async fn opinion(mut f: Flow, task: &str, id: &str, data: Opinion) -> Result<Value> {
    let scope = access(&mut f, task, id).await?;
    if !scope.reviewer {
        return Err(Error::Forbidden);
    }
    if let Opinion::Advise {
        suggestion,
        evidence,
        failure_conditions,
        retry_when,
        confidence,
        validation_cost,
    } = &data
    {
        valid(
            text(suggestion, 4096)
                && text(failure_conditions, 1024)
                && text(retry_when, 1024)
                && *confidence <= 100
                && text(validation_cost, 512)
                && evidence.len() <= 16
                && evidence.iter().all(|r| scope.refs.contains(r)),
        )?;
    }
    if let Some(old) = start(
        &mut f,
        task,
        "seal_opinion",
        &format!("consultations/{id}/opinions"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_opinions (workspace_id,group_id,task_id,consultation_id,agent_id,membership_epoch,opinion)
         SELECT $1,$2,$3,$4,$5,$6,$7 FROM task_consultation_phase
          WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND consultation_id=$4
            AND $5=ANY(reviewers) AND NOT revealed AND clock_timestamp()<deadline ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(id).bind(&a.agent_id)
    .bind(a.membership_epoch).bind(Json(&data)).execute(&mut *f.tx).await.map_err(db_error)?)?;
    f.finish(json!({"status":"recorded","review_mode":"ordinary"}))
        .await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Critique {
    target: String,
    critique: String,
}

pub async fn critique(mut f: Flow, task: &str, id: &str, data: Critique) -> Result<Value> {
    let scope = access(&mut f, task, id).await?;
    if !scope.reviewer || data.target == f.actor.agent_id {
        return Err(Error::Forbidden);
    }
    valid(valid_id(&data.target) && text(&data.critique, 2048))?;
    if let Some(old) = start(
        &mut f,
        task,
        "critique_opinion",
        &format!("consultations/{id}/critiques"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "INSERT INTO task_critiques (workspace_id,group_id,task_id,consultation_id,agent_id,membership_epoch,target,critique)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8 FROM task_consultation_phase c
           JOIN revealed_task_opinions o USING (workspace_id,group_id,task_id,consultation_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.task_id=$3 AND c.consultation_id=$4
            AND c.revealed AND c.decision IS NULL AND o.agent_id=$7 AND o.opinion->>'action'='advise'
         ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(id).bind(&a.agent_id)
    .bind(a.membership_epoch).bind(&data.target).bind(&data.critique)
    .execute(&mut *f.tx).await.map_err(db_error)?)?;
    f.finish(json!({"status":"commented"})).await
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    decision: String,
}

pub async fn decide(mut f: Flow, task: &str, id: &str, data: Decision) -> Result<Value> {
    if !access(&mut f, task, id).await?.creator {
        return Err(Error::Forbidden);
    }
    f.require_owner().await?;
    valid(text(&data.decision, 2048))?;
    if let Some(old) = start(
        &mut f,
        task,
        "decide_consultation",
        &format!("consultations/{id}/decision"),
        &data,
    )
    .await?
    {
        return f.finish(old).await;
    }
    let a = &f.actor;
    one(sqlx::query(
        "UPDATE task_consultations c SET decision=$5 FROM task_consultation_phase v
          WHERE (c.workspace_id,c.group_id,c.task_id,c.consultation_id)
               =(v.workspace_id,v.group_id,v.task_id,v.consultation_id)
            AND c.workspace_id=$1 AND c.group_id=$2 AND c.task_id=$3 AND c.consultation_id=$4
            AND v.revealed AND c.decision IS NULL",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(id)
    .bind(&data.decision)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?)?;
    f.finish(json!({"status":"decided"})).await
}
