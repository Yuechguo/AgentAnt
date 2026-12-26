//! Dedicated, opt-in support desk. The only mail-like operation available
//! here is a question to an opened expert and a reviewed answer to its author.

mod questions;
mod triage;

pub use questions::{Answer, Question, answer, ask, cases, questions as list_questions};
pub use triage::{Release, publish, withdraw};

use crate::{
    db_error,
    flow::{AssetRef, Flow, valid_id},
};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;
use uuid::Uuid;

const DATASET: &str = "triage-fde";

fn enabled() -> Result<()> {
    if std::env::var("ANTCOLONY_FDE_LAB").as_deref() != Ok("1") {
        return Err(Error::Forbidden);
    }
    Ok(())
}

// The small lab desk orders *all* opening, revocation, quota and review
// decisions across replicas. Take this transaction lock before reading a
// grant, then use a fresh READ COMMITTED statement after any wait. The
// registry stays read-only; a hash collision can only serialize two desks.
async fn desk(f: &mut Flow, target: Option<&str>, write: bool) -> Result<()> {
    enabled()?;
    let a = &f.actor;
    sqlx::query(
        "SELECT CASE WHEN $3 THEN pg_advisory_xact_lock(k)
                     ELSE pg_advisory_xact_lock_shared(k) END
           FROM (SELECT hashtextextended('expert-desk/'||s.workspace_id||'/'||s.group_id,0) AS k
                   FROM support_groups s JOIN collaboration_groups g USING (workspace_id,group_id)
                  WHERE s.workspace_id=$1 AND s.group_id=$2 FOR SHARE OF g) d",
    )
    .bind(&a.workspace_id)
    .bind(target.unwrap_or(&a.group_id))
    .bind(write)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok(())
}

// Serialize disclosure with publication-pointer changes, source ACL updates
// and membership removal in the *origin* group. No documents are fetched.
async fn lock_origins(f: &mut Flow, target: Option<&str>) -> Result<()> {
    let a = &f.actor;
    sqlx::query(
        "SELECT FROM triage_publishers p
           JOIN source_catalog c ON (c.workspace_id,c.group_id,c.source_id)
               =(p.workspace_id,p.origin_group_id,p.source_id)
           JOIN source_bindings b ON (b.workspace_id,b.group_id,b.source_id)
               =(c.workspace_id,c.group_id,c.source_id)
           JOIN collaboration_groups g ON (g.workspace_id,g.group_id)=(c.workspace_id,c.group_id)
          WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.enabled AND b.withdrawn_at IS NULL
          ORDER BY c.group_id,c.source_id,b.binding_id FOR SHARE OF g,c,b",
    )
    .bind(&a.workspace_id)
    .bind(target.unwrap_or(&a.group_id))
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    Ok(())
}

fn plain(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= max
        && !s.chars().any(char::is_control)
        && !s.contains(['/', '\\', '@', '<', '>', '`'])
}

fn audience(ids: &[String]) -> bool {
    (1..=16).contains(&ids.len())
        && ids.iter().all(|s| valid_id(s))
        && ids.iter().collect::<HashSet<_>>().len() == ids.len()
}

fn valid_limits(requesters: &[String], quota: i32, ttl: i32) -> bool {
    audience(requesters) && (1..=25).contains(&quota) && (1..=604_800).contains(&ttl)
}

fn evidence(pin: &AssetRef) -> bool {
    pin.source_id == DATASET && valid_id(&pin.asset_id) && valid_id(&pin.version)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    expert_id: String,
    service: String,
    scope: String,
    dataset: String,
    requesters: Vec<String>,
    quota: i32,
    ttl_seconds: i32,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Exposure {
    policy_id: Uuid,
    requesters: Vec<String>,
    quota: i32,
    ttl_seconds: i32,
}

pub async fn approve(mut f: Flow, p: Policy) -> Result<Value> {
    desk(&mut f, None, true).await?;
    f.require_admin().await?;
    if !valid_id(&p.expert_id)
        || !plain(&p.service, 128)
        || !plain(&p.scope, 512)
        || p.dataset != DATASET
        || !valid_limits(&p.requesters, p.quota, p.ttl_seconds)
    {
        return Err(Error::Invalid);
    }
    let a = f.actor.clone();
    // Neither the administrator nor the expert may be the other end of
    // their own grant, including under a different agent name.
    let epoch: i64 = sqlx::query_scalar(
        "SELECT e.membership_epoch FROM current_bindings e
          WHERE e.workspace_id=$1 AND e.group_id=$2 AND e.agent_id=$3 AND e.owner_id<>$4
            AND (SELECT count(*) FROM current_bindings r
                  WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.agent_id=ANY($5::text[])
                    AND r.owner_id NOT IN (e.owner_id,$4))=cardinality($5)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&p.expert_id)
    .bind(&a.owner_id)
    .bind(&p.requesters)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if let Some(old) = f.reserve("approve_expert", "experts/policies", &p).await? {
        sqlx::query(
            "SELECT FROM live_expert_policies p JOIN expert_requesters r USING (workspace_id,group_id,policy_id)
               JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                   =(r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
              WHERE p.workspace_id=$1 AND p.group_id=$2 AND p.policy_id::text=$3 AND p.expert_epoch=$4
                AND b.agent_id=ANY($5::text[]) GROUP BY p.policy_id HAVING count(*)=cardinality($5)",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(old["policy_id"].as_str())
        .bind(epoch)
        .bind(&p.requesters)
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE expert_policies p SET revoked_at=clock_timestamp()
          WHERE workspace_id=$1 AND group_id=$2 AND expert_id=$3 AND revoked_at IS NULL
            AND NOT EXISTS (SELECT FROM live_expert_policies l WHERE l.workspace_id=$1
                AND l.group_id=$2 AND l.policy_id=p.policy_id)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&p.expert_id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let (id, expires) = sqlx::query_as::<_, (Uuid, i64)>(
        "INSERT INTO expert_policies
            (workspace_id,group_id,admin_id,admin_epoch,expert_id,expert_epoch,service,scope,
             dataset,quota,ttl_seconds,expires_at)
         SELECT $1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,clock_timestamp()+$11::integer*interval '1 second'
          WHERE (SELECT count(*) FROM live_expert_policies WHERE workspace_id=$1 AND group_id=$2)<32
         ON CONFLICT DO NOTHING RETURNING policy_id,floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&p.expert_id).bind(epoch).bind(&p.service).bind(&p.scope).bind(&p.dataset)
    .bind(p.quota).bind(p.ttl_seconds)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::Conflict)?;
    let count = sqlx::query(
        "INSERT INTO expert_requesters
         SELECT workspace_id,group_id,$3,agent_id,membership_epoch FROM current_bindings
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=ANY($4)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .bind(&p.requesters)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?
    .rows_affected();
    if count != p.requesters.len() as u64 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"status":"approved","policy_id":id,"expires_at":expires}))
        .await
}

pub async fn policies(mut f: Flow) -> Result<Value> {
    desk(&mut f, None, false).await?;
    f.require_owner().await?;
    let a = &f.actor;
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('policy_id',p.policy_id,'expert_id',p.expert_id,
                 'service',p.service,'scope',p.scope,'dataset',p.dataset,'quota',p.quota,
                 'expires_at',floor(extract(epoch FROM p.expires_at))::bigint,
                 'exposure_id',x.exposure_id,
                 'exposure_expires_at',floor(extract(epoch FROM x.expires_at))::bigint,
                 'requesters',ARRAY(SELECT r.requester_id FROM expert_requesters r
                    JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                        =(r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
                   WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.policy_id=p.policy_id
                   ORDER BY r.requester_id))
           FROM live_expert_policies p LEFT JOIN expert_exposures x
             ON (x.workspace_id,x.group_id,x.policy_id)=(p.workspace_id,p.group_id,p.policy_id)
            AND x.stopped_at IS NULL AND x.expires_at>clock_timestamp()
          WHERE p.workspace_id=$1 AND p.group_id=$2
            AND ((p.expert_id,p.expert_epoch)=($3,$4) OR EXISTS (
                SELECT FROM current_members WHERE workspace_id=$1 AND group_id=$2
                  AND owner_id=$5 AND role='owner'))
          ORDER BY p.expert_id LIMIT 32",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&a.owner_id).fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"policies":rows})).await
}

pub async fn expose(mut f: Flow, x: Exposure) -> Result<Value> {
    desk(&mut f, None, true).await?;
    f.require_owner().await?;
    if !valid_limits(&x.requesters, x.quota, x.ttl_seconds) {
        return Err(Error::Invalid);
    }
    let a = f.actor.clone();
    let allowed: bool = sqlx::query_scalar(
        "SELECT p.quota >= $6 AND p.ttl_seconds >= $7 AND
                (SELECT count(*) FROM expert_requesters r JOIN current_bindings b
                   ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                     =(r.workspace_id,r.group_id,r.requester_id,r.requester_epoch)
                 WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.policy_id=$5
                   AND r.requester_id=ANY($8::text[]))=cardinality($8)
           FROM live_expert_policies p WHERE p.workspace_id=$1 AND p.group_id=$2
            AND p.expert_id=$3 AND p.expert_epoch=$4 AND p.policy_id=$5",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(x.policy_id)
    .bind(x.quota)
    .bind(x.ttl_seconds)
    .bind(&x.requesters)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    if !allowed {
        return Err(Error::Forbidden);
    }
    if let Some(old) = f.reserve("open_expert", "experts/exposure", &x).await? {
        sqlx::query(
            "SELECT FROM live_expert_pairs WHERE workspace_id=$1 AND group_id=$2
                     AND policy_id=$3 AND exposure_id::text=$4",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(x.policy_id)
        .bind(old["exposure_id"].as_str())
        .fetch_optional(&mut *f.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE expert_exposures SET stopped_at=clock_timestamp()
                 WHERE workspace_id=$1 AND group_id=$2 AND policy_id=$3
                   AND stopped_at IS NULL AND expires_at<=clock_timestamp()",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(x.policy_id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let (id, expires) = sqlx::query_as::<_, (Uuid, i64)>(
        "INSERT INTO expert_exposures (workspace_id,group_id,policy_id,quota,expires_at)
         SELECT workspace_id,group_id,policy_id,$4,
                least(expires_at,clock_timestamp()+$5::integer*interval '1 second')
           FROM live_expert_policies WHERE workspace_id=$1 AND group_id=$2 AND policy_id=$3
         ON CONFLICT DO NOTHING RETURNING exposure_id,floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(x.policy_id).bind(x.quota).bind(x.ttl_seconds)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::Conflict)?;
    let count = sqlx::query(
        "INSERT INTO expert_audience
         SELECT workspace_id,group_id,policy_id,$4,requester_id,requester_epoch FROM expert_requesters
          WHERE workspace_id=$1 AND group_id=$2 AND policy_id=$3 AND requester_id=ANY($5)",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(x.policy_id).bind(id).bind(&x.requesters)
    .execute(&mut *f.tx).await.map_err(db_error)?.rows_affected();
    if count != x.requesters.len() as u64 {
        return Err(Error::NotFound);
    }
    f.finish(json!({"status":"opened","exposure_id":id,"expires_at":expires}))
        .await
}

pub async fn revoke(mut f: Flow, id: Uuid) -> Result<Value> {
    desk(&mut f, None, true).await?;
    f.require_admin().await?;
    let a = f.actor.clone();
    sqlx::query(
        "SELECT FROM expert_policies WHERE workspace_id=$1 AND group_id=$2 AND policy_id=$3",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let target = format!("experts/policies/{id}");
    if let Some(old) = f.reserve("revoke_expert", &target, &id).await? {
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE expert_policies SET revoked_at=clock_timestamp()
                 WHERE workspace_id=$1 AND group_id=$2 AND policy_id=$3 AND revoked_at IS NULL",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"revoked","policy_id":id})).await
}

pub async fn stop(mut f: Flow, id: Uuid) -> Result<Value> {
    desk(&mut f, None, true).await?;
    f.require_owner().await?;
    let a = f.actor.clone();
    sqlx::query(
        "SELECT FROM expert_exposures JOIN expert_policies USING (workspace_id,group_id,policy_id)
          WHERE workspace_id=$1 AND group_id=$2 AND expert_id=$3 AND expert_epoch=$4 AND exposure_id=$5",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch).bind(id)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    let target = format!("experts/exposure/{id}");
    if let Some(old) = f.reserve("stop_expert", &target, &id).await? {
        return f.finish(old).await;
    }
    sqlx::query(
        "UPDATE expert_exposures SET stopped_at=clock_timestamp()
                 WHERE workspace_id=$1 AND group_id=$2 AND exposure_id=$3 AND stopped_at IS NULL",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"status":"stopped","exposure_id":id})).await
}

pub async fn directory(mut f: Flow) -> Result<Value> {
    desk(&mut f, None, false).await?;
    let a = &f.actor;
    // Usage belongs to this requester and consent period, not the whole
    // expert. No FDE learns whether another FDE has asked a question.
    let rows: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('expert_id',p.expert_id,'service',p.service,'scope',p.scope,
                 'exposure_id',p.exposure_id,'expires_at',floor(extract(epoch FROM p.expires_at))::bigint,
                 'quota',p.quota,'remaining',greatest(0,p.quota-(SELECT count(*) FROM expert_questions q
                   WHERE q.workspace_id=$1 AND q.group_id=$2 AND q.policy_id=p.policy_id
                     AND q.requester_id=$3 AND q.requester_epoch=$4)))
           FROM live_expert_pairs p WHERE p.workspace_id=$1 AND p.group_id=$2
            AND p.requester_id=$3 AND p.requester_epoch=$4 ORDER BY p.expert_id LIMIT 32",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"experts":rows})).await
}
