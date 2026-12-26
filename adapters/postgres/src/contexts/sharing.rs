//! Consent belongs to two exact task parties. A request grants nothing and
//! cannot be accepted twice, shared in reverse or widened by the publisher.
use super::{
    MAX_READERS, MAX_TTL, Participant, evidence, lock_author, page, participants, unique, verify,
};
use crate::db_error;
use crate::flow::{AssetRef, Flow, valid_id};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::types::Json;
use uuid::Uuid;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Mode {
    Snapshot,
    Follow,
}

impl Mode {
    fn name(&self) -> &'static str {
        match self {
            Self::Snapshot => "snapshot",
            Self::Follow => "follow",
        }
    }

    fn validate(&self, fields: &mut [String], ttl: Option<i32>) -> Result<()> {
        const FIELDS: &[&str] = &[
            "goal",
            "constraints",
            "decisions",
            "plan_rev",
            "progress",
            "facts",
            "hypotheses",
            "negative_results",
            "open_questions",
            "next",
            "refs",
        ];
        if (*self == Self::Follow && fields.is_empty())
            || fields.len() > FIELDS.len()
            || !unique(fields)
            || fields.iter().any(|key| !FIELDS.contains(&key.as_str()))
            || !ttl.is_none_or(|n| (1..=MAX_TTL).contains(&n))
        {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    task_id: String,
    author_agent_id: String,
    context_id: Option<String>,
    mode: Mode,
    #[serde(default)]
    fields: Vec<String>,
    ttl_seconds: Option<i32>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    context_id: String,
    version: i64,
    reader_agent_id: String,
    request_id: Option<Uuid>,
    mode: Mode,
    #[serde(default)]
    fields: Vec<String>,
    ttl_seconds: Option<i32>,
}

async fn peer(f: &mut Flow, task: &str, agent: &str) -> Result<Participant> {
    if !valid_id(agent) || agent == f.actor.agent_id {
        return Err(Error::Invalid);
    }
    participants(f, task, Some(&[agent.to_owned()]))
        .await?
        .pop()
        .ok_or(Error::NotFound)
}

fn receipt_id(old: &Value, field: &str) -> Result<Uuid> {
    serde_json::from_value(old[field].clone()).map_err(|_| Error::Unavailable)
}

pub async fn request(mut f: Flow, mut input: Request) -> Result<Value> {
    input.mode.validate(&mut input.fields, input.ttl_seconds)?;
    if !valid_id(&input.task_id)
        || !input.context_id.as_deref().is_none_or(valid_id)
        || (input.mode == Mode::Follow && input.context_id.is_none())
    {
        return Err(Error::Invalid);
    }
    let reader_grant = f.require_task(&input.task_id).await?;
    let author = peer(&mut f, &input.task_id, &input.author_agent_id).await?;
    if let Some(old) = f
        .reserve("request_context", "context-requests", &input)
        .await?
    {
        let a = &f.actor;
        sqlx::query(
            "SELECT FROM context_requests
              WHERE workspace_id=$1 AND group_id=$2 AND request_id=$3
                AND agent_id=$4 AND membership_epoch=$5 AND mail_grant_id=$6
                AND author_agent_id=$7 AND author_epoch=$8 AND author_grant_id=$9
                AND expires_at>clock_timestamp()",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(receipt_id(&old, "request_id")?)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(reader_grant)
        .bind(&author.agent_id)
        .bind(author.membership_epoch)
        .bind(author.mail_grant_id)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    let id = Uuid::new_v4();
    let a = &f.actor;
    sqlx::query(
        "INSERT INTO context_requests
            (workspace_id,group_id,request_id,task_id,context_id,
             author_agent_id,author_epoch,author_grant_id,agent_id,membership_epoch,mail_grant_id,
             mode,fields,expires_at)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,clock_timestamp()+make_interval(secs=>$14::int))",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id).bind(&input.task_id).bind(&input.context_id)
    .bind(&author.agent_id).bind(author.membership_epoch).bind(author.mail_grant_id)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(reader_grant)
    .bind(input.mode.name()).bind(&input.fields).bind(input.ttl_seconds.unwrap_or(MAX_TTL))
    .execute(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"status":"requested","request_id":id}))
        .await
}

pub async fn requests(mut f: Flow, task: &str, after: Option<Uuid>) -> Result<Value> {
    if !valid_id(task) {
        return Err(Error::Invalid);
    }
    f.require_task(task).await?;
    let a = &f.actor;
    let rows = sqlx::query_scalar(
        "SELECT jsonb_build_object('request_id',q.request_id,'context_id',q.context_id,
                 'author_agent_id',q.author_agent_id,'reader_agent_id',q.agent_id,
                 'mode',q.mode,'fields',q.fields,'expires_at',q.expires_at)
           FROM context_requests q JOIN context_participants r
             USING (workspace_id,group_id,task_id,agent_id,membership_epoch,mail_grant_id)
           JOIN context_participants p
             ON (p.workspace_id,p.group_id,p.task_id,p.agent_id,p.membership_epoch,p.mail_grant_id)
              = (q.workspace_id,q.group_id,q.task_id,q.author_agent_id,q.author_epoch,q.author_grant_id)
          WHERE q.workspace_id=$1 AND q.group_id=$2 AND q.task_id=$3
            AND ((q.author_agent_id=$4 AND q.author_epoch=$5) OR (q.agent_id=$4 AND q.membership_epoch=$5))
            AND q.closed_at IS NULL AND q.expires_at>clock_timestamp()
            AND ($6::uuid IS NULL OR q.request_id>$6) ORDER BY q.request_id LIMIT 51",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task)
    .bind(&a.agent_id).bind(a.membership_epoch).bind(after)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(page(rows, "requests", "request_id")).await
}

pub async fn cancel(mut f: Flow, id: Uuid) -> Result<Value> {
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM context_requests q JOIN task_agents t USING (workspace_id,group_id,task_id)
          WHERE q.workspace_id=$1 AND q.group_id=$2 AND q.request_id=$3
            AND t.agent_id=$4 AND t.membership_epoch=$5
            AND (t.agent_id,t.membership_epoch,t.mail_grant_id) IN (
                (q.agent_id,q.membership_epoch,q.mail_grant_id),
                (q.author_agent_id,q.author_epoch,q.author_grant_id))
          FOR UPDATE OF q FOR SHARE OF t",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if let Some(old) = f
        .reserve(
            "cancel_context_request",
            &format!("context-requests/{id}"),
            &(),
        )
        .await?
    {
        return f.finish(old).await;
    }
    let updated = sqlx::query(
        "UPDATE context_requests SET closed_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND request_id=$3 AND closed_at IS NULL",
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if updated.rows_affected() != 1 {
        return Err(Error::Conflict);
    }
    f.finish(json!({"status":"cancelled","request_id":id}))
        .await
}

async fn consent(f: &mut Flow, input: &Grant, reader: &Participant) -> Result<bool> {
    let Some(id) = input.request_id else {
        return if input.mode == Mode::Snapshot {
            Ok(true)
        } else {
            Err(Error::Invalid)
        };
    };
    let a = &f.actor;
    sqlx::query_scalar(
        "SELECT q.closed_at IS NULL FROM context_requests q JOIN contexts c
             USING (workspace_id,group_id,task_id,author_agent_id,author_epoch,author_grant_id)
          WHERE q.workspace_id=$1 AND q.group_id=$2 AND q.request_id=$3
            AND q.author_agent_id=$4 AND q.author_epoch=$5 AND c.context_id=$6
            AND (q.context_id IS NULL OR q.context_id=c.context_id)
            AND q.agent_id=$7 AND q.membership_epoch=$8 AND q.mail_grant_id=$9
            AND q.mode=$10 AND q.fields=$11 AND q.expires_at>clock_timestamp()
          FOR UPDATE OF q",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&input.context_id)
    .bind(&reader.agent_id)
    .bind(reader.membership_epoch)
    .bind(reader.mail_grant_id)
    .bind(input.mode.name())
    .bind(&input.fields)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

pub async fn grant(mut f: Flow, mut input: Grant) -> Result<Value> {
    input.mode.validate(&mut input.fields, input.ttl_seconds)?;
    if input.version < 1 {
        return Err(Error::Invalid);
    }
    let head = lock_author(&mut f, &input.context_id, false).await?;
    let reader = peer(&mut f, &head.task_id, &input.reader_agent_id).await?;
    let pending = consent(&mut f, &input, &reader).await?;
    let a = &f.actor;
    let Json(refs): Json<Vec<AssetRef>> = sqlx::query_scalar(
        "SELECT card->'refs' FROM readable_contexts
          WHERE workspace_id=$1 AND group_id=$2 AND context_id=$3 AND version=$4
            AND agent_id=$5 AND membership_epoch=$6",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&input.context_id)
    .bind(input.version)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    evidence(&mut f, &head.task_id, &refs, vec![reader.agent_id.clone()]).await?;
    if let Some(old) = f.reserve("grant_context", "grants", &input).await? {
        verify(
            &mut f,
            &input.context_id,
            input.version,
            &[receipt_id(&old, "grant_id")?],
        )
        .await?;
        return f.finish(old).await;
    }
    if !pending {
        return Err(Error::Conflict);
    }
    let a = &f.actor;
    if input.mode == Mode::Follow {
        if input.version != head.head_version {
            return Err(Error::Stale);
        }
        let (count, duplicate): (i64, bool) = sqlx::query_as(
            "SELECT count(*),count(*) FILTER (WHERE agent_id=$4)>0 FROM context_scopes
              WHERE workspace_id=$1 AND group_id=$2 AND context_id=$3 AND mode='follow'",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&input.context_id)
        .bind(&reader.agent_id)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?;
        if duplicate || count >= MAX_READERS as i64 {
            return Err(Error::Conflict);
        }
    }
    // The request is consumed atomically. An approval can only shorten the
    // reader's consent deadline, even when its TTL is measured from now.
    let grant_id: Uuid = sqlx::query_scalar(
        "INSERT INTO context_grants
             (workspace_id,group_id,context_id,version,request_id,agent_id,membership_epoch,
              mail_grant_id,mode,fields,expires_at)
         SELECT c.workspace_id,c.group_id,c.context_id,$4,$5,$6,$7,$8,$9,$10,
                least(c.expires_at,q.expires_at,clock_timestamp()+make_interval(secs=>$11::int))
           FROM contexts c LEFT JOIN context_requests q
             ON q.workspace_id=c.workspace_id AND q.group_id=c.group_id AND q.request_id=$5
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.context_id=$3
         ON CONFLICT DO NOTHING RETURNING grant_id",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&input.context_id)
    .bind(input.version)
    .bind(input.request_id)
    .bind(&reader.agent_id)
    .bind(reader.membership_epoch)
    .bind(reader.mail_grant_id)
    .bind(input.mode.name())
    .bind(&input.fields)
    .bind(input.ttl_seconds.unwrap_or(MAX_TTL))
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Conflict)?;
    if let Some(id) = input.request_id {
        sqlx::query(
            "UPDATE context_requests SET closed_at=clock_timestamp()
              WHERE workspace_id=$1 AND group_id=$2 AND request_id=$3",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(id)
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
    }
    verify(&mut f, &input.context_id, input.version, &[grant_id]).await?;
    f.finish(json!({"status":"granted","grant_id":grant_id,
                    "context_id":input.context_id,"version":input.version}))
        .await
}

pub async fn grants(mut f: Flow, task: &str, after: Option<Uuid>) -> Result<Value> {
    if !valid_id(task) {
        return Err(Error::Invalid);
    }
    f.require_task(task).await?;
    let a = &f.actor;
    let rows = sqlx::query_scalar(
        "SELECT jsonb_build_object('grant_id',grant_id,'request_id',request_id,
                 'context_id',context_id,'version',start_version,'author_agent_id',author_agent_id,
                 'reader_agent_id',agent_id,'mode',mode,'fields',fields,'expires_at',expires_at)
           FROM context_projections
          WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND grant_id IS NOT NULL
            AND ((author_agent_id=$4 AND author_epoch=$5) OR (agent_id=$4 AND membership_epoch=$5))
            AND (mode='snapshot' OR version=head_version)
            AND ($6::uuid IS NULL OR grant_id>$6) ORDER BY grant_id LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(task)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(page(rows, "grants", "grant_id")).await
}

pub async fn revoke_grant(mut f: Flow, id: Uuid) -> Result<Value> {
    // Either original party can stop. Do not require a working dependency or
    // the other party's continuing presence for this destructive-only action.
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM context_grants g JOIN contexts c USING (workspace_id,group_id,context_id)
           JOIN task_agents t ON (t.workspace_id,t.group_id,t.task_id)=(c.workspace_id,c.group_id,c.task_id)
          WHERE g.workspace_id=$1 AND g.group_id=$2 AND g.grant_id=$3
            AND t.agent_id=$4 AND t.membership_epoch=$5
            AND (t.agent_id,t.membership_epoch,t.mail_grant_id) IN (
                (g.agent_id,g.membership_epoch,g.mail_grant_id),
                (c.author_agent_id,c.author_epoch,c.author_grant_id))
          FOR UPDATE OF c FOR SHARE OF t",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    if let Some(old) = f
        .reserve("revoke_context_grant", &format!("grants/{id}"), &())
        .await?
    {
        return f.finish(old).await;
    }
    let updated = sqlx::query(
        "UPDATE context_grants SET revoked_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND grant_id=$3 AND revoked_at IS NULL",
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if updated.rows_affected() != 1 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"status":"revoked","grant_id":id})).await
}
