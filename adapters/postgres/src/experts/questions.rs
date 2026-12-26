use super::{
    AssetRef, Error, Flow, Result, db_error, desk, evidence, lock_origins, plain, valid_id,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Question {
    exposure_id: Uuid,
    question: String,
    product_version: String,
    reply_to: Option<Uuid>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Answer {
    reviewed: bool,
    // Missing is not consent to send a fallback. Require an explicit null.
    #[serde(deserialize_with = "Option::deserialize")]
    evidence: Option<AssetRef>,
}

pub async fn ask(mut f: Flow, q: Question) -> Result<Value> {
    desk(&mut f, None, true).await?;
    if !valid_id(&q.product_version) || !plain(&q.question, 4096) {
        return Err(Error::Invalid);
    }
    let a = f.actor.clone();
    let (policy, quota) = sqlx::query_as::<_, (Uuid, i32)>(
        "SELECT policy_id,quota FROM live_expert_pairs WHERE workspace_id=$1 AND group_id=$2
           AND requester_id=$3 AND requester_epoch=$4 AND exposure_id=$5",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(q.exposure_id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let id = Uuid::new_v4();
    let thread = if let Some(parent) = q.reply_to {
        sqlx::query_scalar::<_, Uuid>(
            "SELECT thread_id FROM live_expert_questions WHERE workspace_id=$1 AND group_id=$2
               AND requester_id=$3 AND requester_epoch=$4 AND exposure_id=$5
               AND question_id=$6 AND reviewed_at IS NOT NULL",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(q.exposure_id)
        .bind(parent)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?
    } else {
        id
    };
    if let Some(old) = f.reserve("ask_expert", "experts/questions", &q).await? {
        return f.finish(old).await;
    }
    // Count only this requester's usage across openings of the same policy.
    // The desk lock prevents two proxy instances from taking the last slot.
    let used: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM expert_questions WHERE workspace_id=$1 AND group_id=$2
           AND requester_id=$3 AND requester_epoch=$4 AND policy_id=$5",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(policy)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if used >= i64::from(quota) {
        return Err(Error::Limited);
    }
    sqlx::query(
        "INSERT INTO expert_questions (workspace_id,group_id,policy_id,exposure_id,
                 requester_id,requester_epoch,question_id,thread_id,reply_to,product_version,question)
         SELECT workspace_id,group_id,policy_id,exposure_id,requester_id,requester_epoch,$6,$7,$8,$9,$10
           FROM live_expert_pairs WHERE workspace_id=$1 AND group_id=$2
            AND requester_id=$3 AND requester_epoch=$4 AND exposure_id=$5 RETURNING question_id",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(q.exposure_id).bind(id).bind(thread).bind(q.reply_to).bind(&q.product_version).bind(&q.question)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    f.finish(json!({"status":"pending","question_id":id,"thread_id":thread}))
        .await
}

pub async fn questions(mut f: Flow, after: Option<Uuid>) -> Result<Value> {
    desk(&mut f, None, false).await?;
    lock_origins(&mut f, None).await?;
    let a = &f.actor;
    if let Some(id) = after {
        sqlx::query(
            "SELECT FROM live_expert_questions WHERE workspace_id=$1 AND group_id=$2
               AND ((expert_id,expert_epoch)=($3,$4) OR (requester_id,requester_epoch)=($3,$4))
               AND question_id=$5",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(id)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::BadCursor)?;
    }
    let mut rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('question_id',q.question_id,'thread_id',q.thread_id,
                'reply_to',q.reply_to,'exposure_id',q.exposure_id,'expert_id',q.expert_id,
                'requester_id',q.requester_id,'product_version',q.product_version,'question',q.question,
                'status',CASE WHEN q.reviewed_at IS NULL THEN 'pending'
                              WHEN q.release_id IS NULL THEN 'needs_review'
                              WHEN c.release_id IS NULL THEN 'withdrawn' ELSE 'answered' END,
                'answer',c.public_case)
           FROM live_expert_questions q LEFT JOIN eligible_expert_cases c
             USING (workspace_id,group_id,question_id,release_id)
          WHERE q.workspace_id=$1 AND q.group_id=$2
            AND ((q.expert_id,q.expert_epoch)=($3,$4) OR (q.requester_id,q.requester_epoch)=($3,$4))
            AND ($5::uuid IS NULL OR (q.asked_at,q.question_id)<(
                SELECT asked_at,question_id FROM expert_questions WHERE workspace_id=$1
                  AND group_id=$2 AND question_id=$5))
          ORDER BY q.asked_at DESC,q.question_id DESC LIMIT 51",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(after).fetch_all(&mut *f.tx).await.map_err(db_error)?;
    let next = (rows.len() > 50).then(|| rows[49]["question_id"].clone());
    rows.truncate(50);
    f.finish(json!({"questions":rows,"next_cursor":next})).await
}

pub async fn cases(mut f: Flow, id: Uuid) -> Result<Value> {
    desk(&mut f, None, false).await?;
    lock_origins(&mut f, None).await?;
    let a = &f.actor;
    // Only the expert can preview candidates, and only for an unanswered
    // question. Following a citation never silently upgrades a revision.
    let rows: Value = sqlx::query_scalar(
        "SELECT coalesce(jsonb_agg(c.public_case ORDER BY c.case_id)
                         FILTER (WHERE c.release_id IS NOT NULL),'[]'::jsonb)
           FROM live_expert_questions q LEFT JOIN eligible_expert_cases c
             ON (c.workspace_id,c.group_id,c.question_id)=(q.workspace_id,q.group_id,q.question_id)
            AND (c.release_id=q.release_id OR
                 (q.reviewed_at IS NULL AND (q.expert_id,q.expert_epoch)=($3,$4)))
          WHERE q.workspace_id=$1 AND q.group_id=$2 AND q.question_id=$5
            AND ((q.expert_id,q.expert_epoch)=($3,$4) OR (q.requester_id,q.requester_epoch)=($3,$4))
          GROUP BY q.question_id",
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
    f.finish(json!({"cases":rows})).await
}

pub async fn answer(mut f: Flow, id: Uuid, input: Answer) -> Result<Value> {
    desk(&mut f, None, true).await?;
    f.require_owner().await?;
    if !input.reviewed || input.evidence.as_ref().is_some_and(|pin| !evidence(pin)) {
        return Err(Error::Invalid);
    }
    let a = f.actor.clone();
    let reviewed: bool = sqlx::query_scalar(
        "SELECT reviewed_at IS NOT NULL FROM live_expert_questions
          WHERE workspace_id=$1 AND group_id=$2 AND expert_id=$3 AND expert_epoch=$4
            AND question_id=$5",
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
    // An explicit deferral discloses no case. Only a requested citation
    // requires the catalog; failure to resolve one must never imply consent
    // to defer. The desk lock covers both checks and the receipt.
    let release = if let Some(pin) = &input.evidence {
        lock_origins(&mut f, None).await?;
        let release_id: Uuid = sqlx::query_scalar(
            "SELECT release_id FROM eligible_expert_cases
              WHERE workspace_id=$1 AND group_id=$2 AND question_id=$3
                AND case_id=$4 AND revision=$5",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .bind(&pin.asset_id)
        .bind(&pin.version)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        Some(release_id)
    } else {
        None
    };
    let target = format!("experts/questions/{id}/answer");
    if let Some(old) = f.reserve("answer_expert", &target, &input).await? {
        return f.finish(old).await;
    }
    if reviewed {
        return Err(Error::Conflict);
    }
    // Re-evaluate the live expert grant and, for citations, joint read
    // access at the final write. Keep all input in bound parameters.
    let mut update = sqlx::QueryBuilder::new(
        "UPDATE expert_questions q SET reviewed_at=clock_timestamp(),release_id=$6
           FROM live_expert_questions v
          WHERE (v.workspace_id,v.group_id,v.question_id)=(q.workspace_id,q.group_id,q.question_id)
            AND v.workspace_id=$1 AND v.group_id=$2 AND v.expert_id=$3 AND v.expert_epoch=$4
            AND v.question_id=$5 AND q.reviewed_at IS NULL",
    );
    if release.is_some() {
        update.push(
            " AND EXISTS (SELECT FROM eligible_expert_cases
                   WHERE workspace_id=$1 AND group_id=$2 AND question_id=$5 AND release_id=$6)",
        );
    }
    let changed = update
        .build()
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(id)
        .bind(release)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
    if changed.rows_affected() != 1 {
        return Err(Error::NotFound);
    }
    let status = if release.is_some() {
        "answered"
    } else {
        "needs_review"
    };
    f.finish(json!({"status":status,"question_id":id})).await
}
