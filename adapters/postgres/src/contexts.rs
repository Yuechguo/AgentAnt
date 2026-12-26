//! Immutable, task-scoped collaboration cards. A snapshot is not a subscription.
mod sharing;
pub use sharing::{Grant, Request, cancel, grant, grants, request, requests, revoke_grant};

use crate::db_error;
use crate::flow::{AssetRef, Flow, valid_id};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

const MAX_TTL: i32 = 7 * 24 * 60 * 60;
const MAX_READERS: usize = 100;
const PAGE: usize = 50;

#[derive(Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Audience {
    Agents { ids: Vec<String> },
    Task {},
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Fact {
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    r#ref: Option<String>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    task_id: String,
    context_id: Option<String>,
    audience: Option<Audience>,
    ttl_seconds: Option<i32>,
    goal: String,
    plan_rev: Option<String>,
    progress: Option<String>,
    next: Option<String>,
    #[serde(default)]
    constraints: Vec<String>,
    #[serde(default)]
    decisions: Vec<String>,
    #[serde(default)]
    facts: Vec<Fact>,
    #[serde(default)]
    hypotheses: Vec<String>,
    #[serde(default)]
    negative_results: Vec<String>,
    #[serde(default)]
    open_questions: Vec<String>,
    #[serde(default)]
    refs: Vec<AssetRef>,
}

fn text(s: &str) -> bool {
    s.len() <= 4096 && !s.trim().is_empty() && !s.contains('\0')
}

fn unique<T: Ord>(values: &mut [T]) -> bool {
    values.sort_unstable();
    values.windows(2).all(|v| v[0] != v[1])
}

impl Publish {
    // Replacement semantics give every field a value, including null/[] on
    // removal. A delta can therefore explicitly clear stale client state.
    fn normalize(&mut self) -> Result<Value> {
        if !valid_id(&self.task_id)
            || !self.context_id.as_deref().is_none_or(valid_id)
            || !self.plan_rev.as_deref().is_none_or(valid_id)
            || !self.ttl_seconds.is_none_or(|n| (1..=MAX_TTL).contains(&n))
            || (self.context_id.is_some() && self.ttl_seconds.is_some())
            || !text(&self.goal)
            || !self.next.as_deref().is_none_or(text)
            || !self.progress.as_deref().is_none_or(text)
            || self.refs.len() > 32
            || !unique(&mut self.refs)
            || self.facts.len() > 32
            || self.facts.iter().any(|f| {
                !text(&f.text)
                    || f.r#ref.as_ref().is_some_and(|id| {
                        self.refs.iter().filter(|r| &r.asset_id == id).count() != 1
                    })
            })
            || [
                &self.constraints,
                &self.decisions,
                &self.hypotheses,
                &self.negative_results,
                &self.open_questions,
            ]
            .iter()
            .any(|v| v.len() > 32 || v.iter().any(|s| !text(s)))
        {
            return Err(Error::Invalid);
        }
        if let Some(Audience::Agents { ids }) = &mut self.audience
            && (ids.is_empty()
                || ids.len() > MAX_READERS
                || !unique(ids)
                || ids.iter().any(|id| !valid_id(id)))
        {
            return Err(Error::Invalid);
        }
        let body = json!({
            "goal":self.goal,"plan_rev":self.plan_rev,"progress":self.progress,"next":self.next,
            "constraints":self.constraints,"decisions":self.decisions,"facts":self.facts,
            "hypotheses":self.hypotheses,"negative_results":self.negative_results,
            "open_questions":self.open_questions,"refs":self.refs
        });
        if body.to_string().len() > 65536 {
            return Err(Error::Invalid);
        }
        Ok(body)
    }
}

fn condition(raw: Option<&str>) -> Result<Option<i64>> {
    let Some(raw) = raw else { return Ok(None) };
    let digits = raw
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(raw);
    if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(Error::Invalid);
    }
    digits.parse().map(Some).map_err(|_| Error::Invalid)
}

#[derive(FromRow)]
struct Head {
    task_id: String,
    head_version: i64,
    revoked: bool,
}

// All writes to a given card or any of its grants serialize on this row.
// Revocation can proceed even if a dependency has already become unreadable.
async fn lock_author(f: &mut Flow, id: &str, revoking: bool) -> Result<Head> {
    if !valid_id(id) {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    sqlx::query_as(
        "SELECT c.task_id,c.head_version,c.revoked_at IS NOT NULL AS revoked
           FROM contexts c JOIN task_agents t
             ON (t.workspace_id,t.group_id,t.task_id,t.agent_id,t.membership_epoch,t.mail_grant_id)
              = (c.workspace_id,c.group_id,c.task_id,c.author_agent_id,c.author_epoch,c.author_grant_id)
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.author_agent_id=$3 AND c.author_epoch=$4
            AND c.context_id=$5 AND ($6 OR (c.revoked_at IS NULL AND c.expires_at>clock_timestamp()))
          FOR UPDATE OF c FOR SHARE OF t",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(id).bind(revoking)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)
}

#[derive(FromRow)]
struct Participant {
    agent_id: String,
    membership_epoch: i64,
    mail_grant_id: Uuid,
}

async fn participants(
    f: &mut Flow,
    task: &str,
    ids: Option<&[String]>,
) -> Result<Vec<Participant>> {
    let a = &f.actor;
    let members: Vec<Participant> = sqlx::query_as(
        r#"SELECT t.agent_id,t.membership_epoch,t.mail_grant_id
           FROM task_agents t JOIN current_bindings b USING (workspace_id,group_id,agent_id,membership_epoch)
          WHERE t.workspace_id=$1 AND t.group_id=$2 AND t.task_id=$3 AND t.agent_id<>$4
            AND t.mail_grant_id IS NOT NULL AND ($5::text[] IS NULL OR t.agent_id=ANY($5))
          ORDER BY t.agent_id COLLATE "C" LIMIT 101 FOR SHARE OF t,b"#,
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(task).bind(&a.agent_id).bind(ids)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    if members.is_empty() || ids.is_some_and(|xs| xs.len() != members.len()) {
        return Err(Error::NotFound);
    }
    if members.len() > MAX_READERS {
        return Err(Error::Invalid);
    }
    Ok(members)
}

// Freeze the source pointer against withdrawal or a concurrent publication
// until the final run-ID check has succeeded and this write has committed.
async fn evidence(
    f: &mut Flow,
    task: &str,
    refs: &[AssetRef],
    mut readers: Vec<String>,
) -> Result<()> {
    if refs.is_empty() {
        return Ok(());
    }
    readers.push(f.actor.agent_id.clone());
    let a = &f.actor;
    crate::flow::check_assets(&mut f.tx, a, refs, &readers, Some(task)).await?;
    let mut sources: Vec<_> = refs.iter().map(|r| r.source_id.as_str()).collect();
    sources.sort_unstable();
    sources.dedup();
    let locked = sqlx::query(
        "SELECT b.binding_id FROM source_bindings b JOIN source_catalog c USING (workspace_id,group_id,source_id)
          WHERE b.workspace_id=$1 AND b.group_id=$2 AND b.source_id=ANY($3)
            AND b.withdrawn_at IS NULL AND (b.task_id IS NULL OR b.task_id=$4)
          ORDER BY b.binding_id FOR SHARE OF c,b",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&sources).bind(task)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    if locked.len() != sources.len() {
        return Err(Error::NotFound);
    }
    Ok(())
}

// Verify both new writes and replays against the exact grant IDs, not a
// fresh audience expansion that might have the same display names.
async fn verify(f: &mut Flow, id: &str, version: i64, grants: &[Uuid]) -> Result<()> {
    let a = &f.actor;
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM context_projections
          WHERE workspace_id=$1 AND group_id=$2 AND author_agent_id=$3 AND author_epoch=$4
            AND context_id=$5 AND version=$6 AND (grant_id IS NULL OR grant_id=ANY($7))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(version)
    .bind(grants)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if count != 1 + grants.len() as i64 {
        return Err(Error::NotFound);
    }
    Ok(())
}

async fn append(
    f: &mut Flow,
    id: &str,
    version: i64,
    body: Value,
    refs: &[AssetRef],
) -> Result<()> {
    let a = &f.actor;
    let pins: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('source_id',x.source_id,'asset_id',x.asset_id,
                                   'version',x.version,'run_id',x.run_id,
                                   'binding_id',x.binding_id,'digest',x.digest)
           FROM readable_assets x JOIN jsonb_to_recordset($5::jsonb)
                AS r(source_id text,asset_id text,version text) USING (source_id,asset_id,version)
          WHERE x.workspace_id=$1 AND x.group_id=$2 AND x.agent_id=$3 AND x.membership_epoch=$4",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(Json(refs))
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if pins.len() != refs.len() {
        return Err(Error::NotFound);
    }
    // A revision may add evidence, never remove a dependency or silently
    // re-pin an old summary to a reimported version with the same name.
    let inserted = sqlx::query(
        "INSERT INTO context_versions
            (workspace_id,group_id,context_id,version,body,pins,changed_fields)
         SELECT $1,$2,$3,$4,$5::jsonb,$6::jsonb,
                ARRAY(SELECT k FROM jsonb_each($5) e(k,val)
                       WHERE val IS DISTINCT FROM (prev.body->k) ORDER BY k)
           FROM (SELECT 1) seed LEFT JOIN context_versions prev
             ON prev.workspace_id=$1 AND prev.group_id=$2 AND prev.context_id=$3 AND prev.version=$4::bigint-1
          WHERE $4=1 OR $6 @> prev.pins",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id).bind(version).bind(body).bind(Json(pins))
    .execute(&mut *f.tx).await.map_err(db_error)?;
    if inserted.rows_affected() != 1 {
        return Err(Error::Invalid);
    }
    Ok(())
}

async fn snapshots(f: &mut Flow, id: &str, readers: &[Participant]) -> Result<Vec<Uuid>> {
    if readers.is_empty() {
        return Ok(vec![]);
    }
    let a = &f.actor;
    let grants = sqlx::query_scalar(
        "INSERT INTO context_grants
           (workspace_id,group_id,context_id,version,agent_id,membership_epoch,mail_grant_id,mode,fields,expires_at)
         SELECT c.workspace_id,c.group_id,c.context_id,c.head_version,r.*,'snapshot','{}',c.expires_at
           FROM contexts c CROSS JOIN unnest($4::text[],$5::bigint[],$6::uuid[]) r
          WHERE c.workspace_id=$1 AND c.group_id=$2 AND c.context_id=$3
          RETURNING grant_id",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(id)
    .bind(readers.iter().map(|r| r.agent_id.as_str()).collect::<Vec<_>>())
    .bind(readers.iter().map(|r| r.membership_epoch).collect::<Vec<_>>())
    .bind(readers.iter().map(|r| r.mail_grant_id).collect::<Vec<_>>())
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    if grants.len() != readers.len() {
        return Err(Error::Unavailable);
    }
    Ok(grants)
}

pub async fn publish(mut f: Flow, mut input: Publish, if_match: Option<&str>) -> Result<Value> {
    let body = input.normalize()?;
    let expected = condition(if_match)?;
    let discussion = f.require_task(&input.task_id).await?;
    let mut followers: Vec<(Uuid, String)> = vec![];
    let mut target = "contexts".to_owned();
    let mut current = None;
    if let Some(id) = &input.context_id {
        let head = lock_author(&mut f, id, false).await?;
        if head.task_id != input.task_id {
            return Err(Error::NotFound);
        }
        verify(&mut f, id, head.head_version, &[]).await?;
        current = Some(head.head_version);
        target = format!("contexts/{id}");
        followers = sqlx::query_as(
            "SELECT grant_id,agent_id FROM context_scopes
              WHERE workspace_id=$1 AND group_id=$2 AND context_id=$3 AND mode='follow' LIMIT 101",
        )
        .bind(&f.actor.workspace_id)
        .bind(&f.actor.group_id)
        .bind(id)
        .fetch_all(&mut *f.tx)
        .await
        .map_err(db_error)?;
    }
    let recipients = match &input.audience {
        None => vec![],
        Some(Audience::Agents { ids }) => participants(&mut f, &input.task_id, Some(ids)).await?,
        Some(Audience::Task {}) => participants(&mut f, &input.task_id, None).await?,
    };
    let mut readers: Vec<_> = recipients
        .iter()
        .map(|p| p.agent_id.clone())
        .chain(followers.iter().map(|(_, name)| name.clone()))
        .collect();
    readers.sort_unstable();
    readers.dedup();
    if readers.len() > MAX_READERS {
        return Err(Error::Invalid);
    }
    evidence(&mut f, &input.task_id, &input.refs, readers).await?;
    if let Some(old) = f
        .reserve("publish_context", &target, &(&input, expected))
        .await?
    {
        let id = old["context_id"].as_str().ok_or(Error::Unavailable)?;
        let version = old["version"].as_i64().ok_or(Error::Unavailable)?;
        let grants: Vec<Uuid> =
            serde_json::from_value(old["grant_ids"].clone()).map_err(|_| Error::Unavailable)?;
        verify(&mut f, id, version, &grants).await?;
        return f.finish(old).await;
    }
    if expected != current {
        return Err(Error::Stale);
    }
    let a = &f.actor;
    let (id, version) = if let Some(id) = input.context_id {
        let version = sqlx::query_scalar(
            "UPDATE contexts SET head_version=head_version+1
              WHERE workspace_id=$1 AND group_id=$2 AND context_id=$3 RETURNING head_version",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&id)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?;
        (id, version)
    } else {
        let id = format!("ctx-{}", Uuid::new_v4());
        sqlx::query(
            "INSERT INTO contexts
               (workspace_id,group_id,context_id,task_id,author_agent_id,author_epoch,author_grant_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+make_interval(secs=>$8::int))",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&id).bind(&input.task_id)
        .bind(&a.agent_id).bind(a.membership_epoch).bind(discussion)
        .bind(input.ttl_seconds.unwrap_or(MAX_TTL))
        .execute(&mut *f.tx).await.map_err(db_error)?;
        (id, 1)
    };
    append(&mut f, &id, version, body, &input.refs).await?;
    let mut grants = snapshots(&mut f, &id, &recipients).await?;
    let result = json!({"status":"published","context_id":id,"version":version,"grant_ids":grants});
    grants.extend(followers.into_iter().map(|(grant, _)| grant));
    verify(&mut f, &id, version, &grants).await?;
    f.finish(result).await
}

pub async fn revoke(mut f: Flow, id: &str, if_match: Option<&str>) -> Result<Value> {
    let expected = condition(if_match)?;
    let head = lock_author(&mut f, id, true).await?;
    if let Some(old) = f
        .reserve("revoke_context", &format!("contexts/{id}"), &expected)
        .await?
    {
        return f.finish(old).await;
    }
    if head.revoked {
        return Err(Error::NotFound);
    }
    if expected != Some(head.head_version) {
        return Err(Error::Stale);
    }
    sqlx::query(
        "UPDATE contexts SET revoked_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND context_id=$3",
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"revoked","context_id":id,"version":head.head_version}))
        .await
}

fn page(mut rows: Vec<Value>, key: &str, cursor: &str) -> Value {
    let next = if rows.len() > PAGE {
        rows.truncate(PAGE);
        rows[PAGE - 1][cursor].clone()
    } else {
        Value::Null
    };
    json!({(key):rows,"next_cursor":next})
}

pub async fn list(mut f: Flow, task: &str, after: Option<&str>) -> Result<Value> {
    if !valid_id(task) || !after.is_none_or(valid_id) {
        return Err(Error::Invalid);
    }
    f.require_task(task).await?;
    let a = &f.actor;
    let rows = sqlx::query_scalar(
        "SELECT DISTINCT ON (context_id) meta||body FROM context_projections
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND task_id=$5 AND ($6::text IS NULL OR context_id>$6)
          ORDER BY context_id,version DESC,cardinality(fields)=0 DESC,mode DESC LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(page(rows, "contexts", "context_id")).await
}

pub async fn get(mut f: Flow, id: &str, version: i64) -> Result<Value> {
    if !valid_id(id) || version < 1 {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let card = sqlx::query_scalar(
        "SELECT meta||body FROM context_projections
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND context_id=$5 AND version=$6
          ORDER BY cardinality(fields)=0 DESC,mode DESC LIMIT 1",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(version)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    f.finish(card).await
}

pub async fn changes(mut f: Flow, id: &str, after: i64) -> Result<Value> {
    if !valid_id(id) || after < 0 {
        return Err(Error::Invalid);
    }
    // Read exactly two projections IN THE SAME STATEMENT. Neither another
    // snapshot grant nor a previous subscription can supply the baseline.
    let a = &f.actor;
    let rows: Vec<(i64, i64, Value, Value)> = sqlx::query_as(
        "SELECT version,head_version,meta,body FROM context_projections
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
            AND context_id=$5 AND mode='follow' AND version IN (head_version,$6)
          ORDER BY version DESC LIMIT 2",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let (version, _, meta, body) = rows.first().filter(|r| r.0 == r.1).ok_or(Error::NotFound)?;
    if after > *version {
        return Err(Error::BadCursor);
    }
    let baseline = rows
        .iter()
        .find(|r| r.0 == after && r.2["grant_id"] == meta["grant_id"]);
    let mut delta = body.as_object().ok_or(Error::Unavailable)?.clone();
    if let Some((_, _, _, old)) = baseline {
        delta.retain(|k, v| old.get(k) != Some(v));
    }
    let mut result = meta.clone();
    result["after"] = json!(after);
    result["reset"] = json!(baseline.is_none());
    result["changes"] = json!(delta);
    f.finish(result).await
}
