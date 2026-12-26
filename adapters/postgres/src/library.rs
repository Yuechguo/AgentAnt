//! Private notes and immutable, independently reviewed group releases.
//! `library_live` is also checked on private review reads and replay. Only
//! `readable_library` participates in shared search and cross-scope citations.

mod bindings;
mod document;
mod memories;

pub(crate) use bindings::skills;
pub use bindings::{Binding, Install, bindings, change_binding, install};
pub use document::Draft;
pub use memories::{Memory, change_memory, memories, memory, save_memory};

use crate::{
    db_error,
    flow::{AssetRef, Flow, valid_id},
};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

fn text(value: &str, bytes: usize) -> bool {
    value.len() <= bytes
        && !value.trim().is_empty()
        && !value
            .chars()
            .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
}

fn number(s: &str) -> Result<i64> {
    s.parse::<i64>()
        .ok()
        .filter(|v| *v > 0 && v.to_string() == s)
        .ok_or(Error::Invalid)
}

fn digest(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
}

async fn live_reader(f: &mut Flow, id: Uuid, version: i64) -> Result<()> {
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM library_live v JOIN library_readers r USING (workspace_id,group_id,run_id)
          WHERE (workspace_id,group_id,r.agent_id,r.membership_epoch,v.asset_id,v.version)
              = ($1,$2,$3,$4,$5,$6)",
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
    Ok(())
}

async fn reviewer_epoch(f: &mut Flow, input: &Draft) -> Result<i64> {
    let a = &f.actor;
    let (count, reviewer): (i64, Option<i64>) = sqlx::query_as(
        "SELECT count(*),max(membership_epoch) FILTER (WHERE agent_id=$4 AND owner_id<>$5)
           FROM current_bindings WHERE workspace_id=$1 AND group_id=$2 AND agent_id=ANY($3)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&input.audience)
    .bind(&input.reviewer)
    .bind(&a.owner_id)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if count != input.audience.len() as i64 {
        return Err(Error::NotFound);
    }
    reviewer.ok_or(Error::Forbidden)
}

async fn insert_version(
    f: &mut Flow,
    input: &Draft,
    id: Uuid,
    version: i64,
    reviewer_epoch: i64,
) -> Result<()> {
    let a = &f.actor;
    let run = Uuid::new_v4();
    // Seal the exact review packet and a fresh release identity. Neither a
    // re-upload with the same name nor another version can reuse approval.
    sqlx::query(
        "INSERT INTO library_versions
         (workspace_id,group_id,asset_id,version,run_id,policy_rev,reviewer_id,reviewer_epoch,
          memory_id,memory_version,document,digest,review_digest)
         VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11::jsonb,
                 encode(sha256(convert_to($11::jsonb->>'body','UTF8')),'hex'),
                 encode(sha256(convert_to($5::uuid::text || ':' || $11::jsonb::text,'UTF8')),'hex'))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .bind(version)
    .bind(run)
    .bind(f.policy_rev)
    .bind(&input.reviewer)
    .bind(reviewer_epoch)
    .bind(input.memory.as_ref().map(|m| m.id))
    .bind(input.memory.as_ref().map(|m| m.version))
    .bind(input.candidate())
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "INSERT INTO library_readers (workspace_id,group_id,run_id,agent_id,membership_epoch)
         SELECT workspace_id,group_id,$3,agent_id,membership_epoch FROM current_bindings
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=ANY($4)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(run)
    .bind(&input.audience)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if !input.dependencies.is_empty() {
        // A task-only import must not become a group-scoped publication.
        sqlx::query(
            "INSERT INTO library_evidence
             (workspace_id,group_id,run_id,source_id,asset_id,version,binding_id,source_run_id,digest)
             SELECT p.workspace_id,p.group_id,$3,p.source_id,p.asset_id,p.version,p.binding_id,p.run_id,p.digest
               FROM jsonb_to_recordset($6) AS pin(source_id text,asset_id text,version text)
               JOIN readable_assets p USING (source_id,asset_id,version)
               JOIN source_bindings b ON b.binding_id=p.binding_id
              WHERE (p.workspace_id,p.group_id,p.agent_id,p.membership_epoch)=($1,$2,$4,$5)
                AND b.task_id IS NULL",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(run)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(sqlx::types::Json(&input.dependencies))
        .execute(&mut *f.tx)
        .await
        .map_err(db_error)?;
    }
    // Counts and all pinned runs, for every reader, must already match.
    live_reader(f, id, version).await
}

pub async fn draft(mut f: Flow, mut input: Draft) -> Result<Value> {
    f.require_owner().await?;
    input.normalize(&f.actor.agent_id)?;
    let reviewer = reviewer_epoch(&mut f, &input).await?;
    f.check_assets(&input.dependencies, &input.audience).await?;
    let memory = if let Some(m) = &input.memory {
        let (current, present) = memories::lock_memory(&mut f, m.id).await?;
        if !present {
            return Err(Error::NotFound);
        }
        Some((current, m.version))
    } else {
        None
    };
    let a = &f.actor;
    let head: Option<(i64, String)> = if let Some(id) = input.asset_id {
        Some(
            sqlx::query_as(
                "SELECT latest,kind FROM library_assets
              WHERE (workspace_id,group_id,author_id,author_epoch,asset_id)=($1,$2,$3,$4,$5)
              FOR UPDATE",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(&a.agent_id)
            .bind(a.membership_epoch)
            .bind(id)
            .fetch_optional(&mut *f.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?,
        )
    } else {
        None
    };
    if let Some(old) = f.reserve("draft_asset", "assets/drafts", &input).await? {
        let id = serde_json::from_value(old["asset_id"].clone()).map_err(|_| Error::Unavailable)?;
        let v = number(old["version"].as_str().ok_or(Error::Unavailable)?)?;
        live_reader(&mut f, id, v).await?;
        return f.finish(old).await;
    }
    if memory.is_some_and(|(current, expected)| current != expected) {
        return Err(Error::Stale);
    }
    let a = &f.actor;
    let (id, version): (Uuid, i64) = match (input.asset_id, head) {
        (Some(id), Some((latest, kind))) => {
            if kind != input.kind {
                return Err(Error::Conflict);
            }
            if input.base_version != Some(latest.to_string()) {
                return Err(Error::Stale);
            }
            // A revision may refresh its evidence, but cannot silently drop
            // a memory/source dependency and escape the withdrawal chain.
            sqlx::query_as(
                "UPDATE library_assets a SET latest=a.latest+1 FROM library_versions v
                  WHERE (a.workspace_id,a.group_id,a.asset_id)=($1,$2,$3)
                    AND (v.workspace_id,v.group_id,v.asset_id,v.version)=($1,$2,$3,a.latest)
                    AND (v.memory_id IS NULL OR v.memory_id=$4)
                    AND NOT EXISTS (
                        SELECT FROM library_evidence e
                         WHERE (e.workspace_id,e.group_id,e.run_id)=($1,$2,v.run_id)
                           AND NOT EXISTS (
                               SELECT FROM jsonb_to_recordset($5) AS pin(source_id text,asset_id text)
                                WHERE (pin.source_id,pin.asset_id)=(e.source_id,e.asset_id)
                           )
                    ) RETURNING a.asset_id,a.latest",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(id)
            .bind(input.memory.as_ref().map(|m| m.id))
            .bind(sqlx::types::Json(&input.dependencies))
            .fetch_optional(&mut *f.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Invalid)?
        }
        (None, None) => sqlx::query_as(
            "INSERT INTO library_assets (workspace_id,group_id,author_id,author_epoch,kind)
             VALUES ($1,$2,$3,$4,$5) RETURNING asset_id,latest",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(&input.kind)
        .fetch_one(&mut *f.tx)
        .await
        .map_err(db_error)?,
        _ => return Err(Error::Invalid),
    };
    insert_version(&mut f, &input, id, version, reviewer).await?;
    f.finish(json!({"asset_id":id,"version":version.to_string(),"status":"draft"}))
        .await
}

pub async fn reviews(mut f: Flow, after: Option<Uuid>) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let mut rows: Vec<(Uuid, Value)> = sqlx::query_as(
        "SELECT run_id,jsonb_build_object('asset_id',asset_id,'version',version::text,
                                         'status',state,'kind',kind)
           FROM library_live WHERE workspace_id=$1 AND group_id=$2
            AND ((author_id,author_epoch)=($3,$4)
              OR (state='submitted' AND (reviewer_id,reviewer_epoch)=($3,$4)))
            AND ($5::uuid IS NULL OR run_id>$5) ORDER BY run_id LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = (rows.len() > 50).then(|| rows[49].0);
    rows.truncate(50);
    let items: Vec<_> = rows.into_iter().map(|(_, item)| item).collect();
    f.finish(json!({"reviews":items,"next_cursor":next})).await
}

pub async fn packet(mut f: Flow, id: Uuid, version: &str) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let value = sqlx::query_scalar(
        "SELECT jsonb_build_object('asset_id',asset_id,'version',version::text,'status',state,
                  'digest',digest,'review_digest',review_digest,'candidate',document)
           FROM library_live
          WHERE (workspace_id,group_id,asset_id,version)=($1,$2,$5,$6)
            AND ((author_id,author_epoch)=($3,$4)
              OR (state='submitted' AND (reviewer_id,reviewer_epoch)=($3,$4)))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(number(version)?)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    f.finish(value).await
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Decision {
    Submit,
    Approve,
    Reject,
    Withdraw,
    Recommend,
    Unrecommend,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Review {
    asset_id: Uuid,
    version: String,
    action: Decision,
    review_digest: Option<String>,
}

#[derive(sqlx::FromRow)]
struct Pending {
    state: String,
    author: bool,
    reviewer: bool,
    bindable: bool,
    review_digest: String,
}

async fn authorize_review(f: &mut Flow, r: &Review, version: i64) -> Result<Pending> {
    use Decision::*;
    if matches!(r.action, Recommend | Unrecommend) {
        f.require_admin().await?;
    } else {
        f.require_owner().await?;
    }
    let a = &f.actor;
    let p: Pending = sqlx::query_as(
        "SELECT v.state,(a.author_id,a.author_epoch)=($3,$4) AS author,
                (v.reviewer_id,v.reviewer_epoch)=($3,$4) AS reviewer,v.review_digest,
                a.kind='skill' AND coalesce(v.document @> '{\"allow_bind\":true}',false) AS bindable
           FROM library_versions v JOIN library_assets a USING (workspace_id,group_id,asset_id)
          WHERE (workspace_id,group_id,asset_id,v.version)=($1,$2,$5,$6)
          FOR UPDATE OF v",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(r.asset_id)
    .bind(version)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if !p.author && p.state == "draft" {
        return Err(Error::NotFound);
    }
    match r.action {
        Submit if !p.author => return Err(Error::NotFound),
        Approve | Reject if p.author => return Err(Error::Forbidden),
        Approve | Reject if !p.reviewer => return Err(Error::NotFound),
        Withdraw => {
            // Emergency shutdown remains possible even if an upstream source
            // is offline. It cannot return the packet or re-enable a version.
            if !p.author {
                if !matches!(p.state.as_str(), "approved" | "withdrawn") {
                    return Err(Error::NotFound);
                }
                if !p.reviewer {
                    match f.require_admin().await {
                        Err(Error::Forbidden) => return Err(Error::NotFound),
                        result => result?,
                    }
                }
            }
            return Ok(p);
        }
        _ => {}
    }
    live_reader(f, r.asset_id, version).await?;
    Ok(p)
}

pub async fn review(mut f: Flow, input: Review) -> Result<Value> {
    use Decision::*;
    let version = number(&input.version)?;
    let decision = matches!(input.action, Approve | Reject);
    if decision != input.review_digest.is_some()
        || input.review_digest.as_deref().is_some_and(|d| !digest(d))
    {
        return Err(Error::Invalid);
    }
    let current = authorize_review(&mut f, &input, version).await?;
    if let Some(old) = f.reserve("review_asset", "reviews", &input).await? {
        return f.finish(old).await;
    }
    if decision && input.review_digest.as_ref() != Some(&current.review_digest) {
        return Err(Error::Stale);
    }
    let (state, recommendation) = match (input.action, current.state.as_str()) {
        (Submit, "draft") => ("submitted", None),
        (Approve, "submitted") => ("approved", None),
        (Reject, "submitted") => ("rejected", None),
        (Recommend, "approved") if current.bindable => ("approved", Some(true)),
        (Unrecommend, "approved") if current.bindable => ("approved", Some(false)),
        (Withdraw, "withdrawn") => return Err(Error::Conflict),
        (Withdraw, _) => ("withdrawn", Some(false)),
        _ => return Err(Error::Conflict),
    };
    let a = &f.actor;
    sqlx::query(
        "UPDATE library_versions SET state=$5,recommended=coalesce($6,recommended),
             reviewed_at=CASE WHEN $7 THEN clock_timestamp() ELSE reviewed_at END,
             document=CASE WHEN $5='withdrawn' THEN NULL ELSE document END
          WHERE (workspace_id,group_id,asset_id,version)=($1,$2,$3,$4)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(input.asset_id)
    .bind(version)
    .bind(state)
    .bind(recommendation)
    .bind(decision)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let status = match input.action {
        Recommend => "recommended",
        Unrecommend => "unrecommended",
        _ => state,
    };
    f.finish(json!({"asset_id":input.asset_id,"version":input.version,"status":status}))
        .await
}

pub async fn changes(mut f: Flow, id: Uuid, version: &str, from: &str) -> Result<Value> {
    let (from, to) = (number(from)?, number(version)?);
    if from >= to {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT document FROM library_published
          WHERE (workspace_id,group_id,agent_id,membership_epoch,asset_id)=($1,$2,$3,$4,$5)
            AND version IN ($6,$7) ORDER BY version",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(from)
    .bind(to)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let [before, after]: [Value; 2] = rows.try_into().map_err(|_| Error::NotFound)?;
    f.finish(document::diff(before, after)?).await
}
