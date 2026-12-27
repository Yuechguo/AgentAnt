use super::{direct, owned, transition, views};
use crate::{Tx, commands::protocol_mail, db_error, flow::Flow};
use ant_application::{
    AssetRef, Error, Kind, Result, identifier,
    workflows::{Approval, Draft},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::types::Json;
use std::collections::BTreeSet;
use uuid::Uuid;

type Audience = Vec<(String, i64)>;

async fn audience(f: &mut Flow, ids: &[String]) -> Result<Audience> {
    if !(1..=64).contains(&ids.len())
        || ids.iter().any(|s| !identifier(s) || *s == f.actor.agent_id)
        || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
    {
        return Err(Error::Invalid);
    }
    let rows: Audience = sqlx::query_as(
        r#"SELECT agent_id,membership_epoch FROM current_bindings
           WHERE workspace_id=$1 AND group_id=$2 AND agent_id=ANY($3)
           ORDER BY agent_id COLLATE "C" FOR SHARE"#,
    )
    .bind(&f.actor.workspace_id)
    .bind(&f.actor.group_id)
    .bind(ids)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    if rows.len() != ids.len() {
        return Err(Error::NotFound);
    }
    Ok(rows)
}

/// Pin the full dependency union, not just the sources the draft writer
/// remembered to mention. The run lock serializes draft/approval/correction.
async fn evidence(tx: &mut Tx, run: Uuid) -> Result<Vec<AssetRef>> {
    let total: i32 = sqlx::query_scalar("SELECT total FROM workflow_runs WHERE run_id=$1")
        .bind(run)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
    let data = views::steps(tx, run, None).await?;
    if data.len() != total as usize {
        return Err(Error::NotFound);
    }
    let mut pins = BTreeSet::new();
    for mut item in data {
        let refs: Vec<AssetRef> =
            serde_json::from_value(item["asset_refs"].take()).map_err(|_| Error::Unavailable)?;
        pins.extend(refs);
    }
    if pins.len() > 16 {
        return Err(Error::Limited);
    }
    Ok(pins.into_iter().collect())
}

fn fingerprint(
    run: Uuid,
    revision: i64,
    body: &str,
    recipients: &Audience,
    pins: &[AssetRef],
) -> String {
    let data = json!(["agentant.draft/1", run, revision, body, recipients, pins]);
    format!("{:x}", Sha256::digest(data.to_string()))
}

pub async fn draft(mut f: Flow, run: Uuid, input: Draft) -> Result<Value> {
    if input.body.trim().is_empty() || input.body.contains('\0') || input.body.len() > 32768 {
        return Err(Error::Invalid);
    }
    let current = owned(&mut f, run).await?;
    let recipients = audience(&mut f, &input.recipients).await?;
    let pins = evidence(&mut f.tx, run).await?;
    f.check_assets(&pins, &input.recipients).await?;
    if let Some(old) = f
        .reserve("workflow_draft", &format!("workflows/{run}/draft"), &input)
        .await?
    {
        return f.finish(old).await;
    }
    if current.revision != input.revision {
        return Err(Error::Stale);
    }
    if !matches!(current.status.as_str(), "ready" | "awaiting_approval") {
        return Err(Error::Conflict);
    }
    let revision = transition(&mut f.tx, run, "awaiting_approval").await?;
    let digest = fingerprint(run, revision, &input.body, &recipients, &pins);
    sqlx::query(
        "INSERT INTO workflow_drafts(run_id,revision,body,recipients,asset_refs,digest)
            VALUES ($1,$2,$3,$4,$5,$6)",
    )
    .bind(run)
    .bind(revision)
    .bind(&input.body)
    .bind(Json(recipients))
    .bind(Json(pins))
    .bind(&digest)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"run_id":run,"revision":revision,"status":"awaiting_approval","digest":digest}))
        .await
}

pub async fn approve(mut f: Flow, run: Uuid, input: Approval) -> Result<Value> {
    f.require_owner().await?;
    let current = owned(&mut f, run).await?;
    let (body, Json(expected), stored) = sqlx::query_as::<_, (String, Json<Audience>, String)>(
        "SELECT body,recipients,digest FROM workflow_drafts WHERE run_id=$1 AND revision=$2",
    )
    .bind(run)
    .bind(input.revision)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Stale)?;
    let ids: Vec<_> = expected.iter().map(|(id, _)| id.clone()).collect();
    let recipients = audience(&mut f, &ids).await?;
    let pins = evidence(&mut f.tx, run).await?;
    f.check_assets(&pins, &ids).await?;
    if expected != recipients
        || fingerprint(run, input.revision, &body, &recipients, &pins) != stored
        || input.digest != stored
    {
        return Err(Error::Stale);
    }
    if let Some(old) = f
        .reserve(
            "workflow_approve",
            &format!("workflows/{run}/approve"),
            &input,
        )
        .await?
    {
        return f.finish(old).await;
    }
    if current.revision != input.revision || current.status != "awaiting_approval" {
        return Err(Error::Stale);
    }
    // Internal publish only. We cannot promise exactly-once side effects in
    // unrelated external systems. No widening to the current group membership.
    let mut messages = Vec::with_capacity(ids.len());
    for recipient in &ids {
        let mail = direct(recipient, Kind::Info, body.clone(), None, pins.clone());
        let (tx, message) = protocol_mail(f.tx, &f.actor, Uuid::new_v4(), mail).await?;
        f.tx = tx;
        messages.push(message);
    }
    f.check_assets(&pins, &ids).await?;
    let revision = transition(&mut f.tx, run, "published").await?;
    f.finish(
        json!({"run_id":run,"revision":revision,"status":"published",
                    "digest":stored,"message_ids":messages}),
    )
    .await
}
