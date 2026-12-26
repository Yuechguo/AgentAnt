use super::{AssetRef, Draft, Flow, db_error, digest, number, valid_id};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Bind,
    Unbind,
    Lock,
    Unlock,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    action: Action,
    asset: AssetRef,
    digest: String,
    task_id: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Install {
    asset: AssetRef,
    digest: String,
    task_id: String,
}

fn own_agent(f: &Flow, agent: &str) -> Result<()> {
    if !valid_id(agent) || f.actor.agent_id != agent {
        return Err(Error::NotFound);
    }
    Ok(())
}

async fn task(f: &mut Flow, id: &str) -> Result<Uuid> {
    if !valid_id(id) {
        return Err(Error::Invalid);
    }
    f.require_task(id).await
}

// A search hit (especially an imported read-only Skill) is not a bind grant.
// Serialize all changes and explicit exports with withdrawal of this version.
async fn authorized(f: &mut Flow, pin: &AssetRef, checksum: &str) -> Result<(Uuid, Uuid, String)> {
    if pin.source_id != "library" {
        return Err(Error::Forbidden);
    }
    let id = Uuid::parse_str(&pin.asset_id).map_err(|_| Error::Invalid)?;
    if id.to_string() != pin.asset_id || !digest(checksum) {
        return Err(Error::Invalid);
    }
    let a = &f.actor;
    let run: Uuid = sqlx::query_scalar(
        "SELECT v.run_id FROM library_versions v
           JOIN library_readers r USING (workspace_id,group_id,run_id)
          WHERE (workspace_id,group_id,r.agent_id,r.membership_epoch,v.asset_id,v.version)
              = ($1,$2,$3,$4,$5,$6)
            AND v.state='approved' FOR UPDATE OF v",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(id)
    .bind(number(&pin.version)?)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let actual: String = sqlx::query_scalar(
        "SELECT digest FROM library_bindable
          WHERE (workspace_id,group_id,agent_id,membership_epoch,run_id)=($1,$2,$3,$4,$5)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(run)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok((id, run, actual))
}

// Used directly inside bootstrap's transaction. In particular, a status-only
// participant gets an empty array, not the recommendations or a prior grant.
pub(crate) async fn skills(f: &mut Flow, task_id: &str) -> Result<Value> {
    let a = &f.actor;
    let items = sqlx::query_scalar(
        "SELECT descriptor FROM library_locked
          WHERE (workspace_id,group_id,agent_id,membership_epoch,task_id)=($1,$2,$3,$4,$5)
          ORDER BY asset_id LIMIT 100",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task_id)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    Ok(Value::Array(items))
}

pub async fn bindings(mut f: Flow, agent: &str, task_id: Option<&str>) -> Result<Value> {
    own_agent(&f, agent)?;
    let active = if let Some(id) = task_id {
        task(&mut f, id).await?;
        skills(&mut f, id).await?
    } else {
        let a = &f.actor;
        Value::Array(sqlx::query_scalar(
            "SELECT descriptor FROM library_bindable
               JOIN library_bindings USING (workspace_id,group_id,agent_id,membership_epoch,run_id,digest)
              WHERE (workspace_id,group_id,agent_id,membership_epoch)=($1,$2,$3,$4)
              ORDER BY asset_id,version DESC LIMIT 100",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(agent).bind(a.membership_epoch)
        .fetch_all(&mut *f.tx).await.map_err(db_error)?)
    };
    let a = &f.actor;
    let recommended: Vec<Value> = sqlx::query_scalar(
        "SELECT descriptor FROM library_bindable
          WHERE (workspace_id,group_id,agent_id,membership_epoch)=($1,$2,$3,$4)
            AND recommended ORDER BY asset_id,version DESC LIMIT 100",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(agent)
    .bind(a.membership_epoch)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"skills":active,"recommended":recommended}))
        .await
}

async fn lock(f: &mut Flow, asset: Uuid, run: Uuid, task_id: &str, grant: Uuid) -> Result<u64> {
    let a = &f.actor;
    // Never replace a live lock. An obsolete grant or withdrawn version
    // must not monopolize the slot when the Owner chooses another version.
    sqlx::query(
        "DELETE FROM library_task_locks l
          WHERE (workspace_id,group_id,agent_id,membership_epoch,task_id,asset_id)
              = ($1,$2,$3,$4,$5,$6)
            AND (mail_grant_id<>$7 OR NOT EXISTS (
                SELECT FROM library_bindable s
                 WHERE (s.workspace_id,s.group_id,s.agent_id,s.membership_epoch,s.run_id)
                     = (l.workspace_id,l.group_id,l.agent_id,l.membership_epoch,l.run_id)
            ))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task_id)
    .bind(asset)
    .bind(grant)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let inserted = sqlx::query(
        "INSERT INTO library_task_locks
         (workspace_id,group_id,agent_id,membership_epoch,task_id,asset_id,mail_grant_id,run_id)
         SELECT workspace_id,group_id,agent_id,membership_epoch,$5,$6,$7,run_id
           FROM library_bindings
          WHERE (workspace_id,group_id,agent_id,membership_epoch,run_id)=($1,$2,$3,$4,$8)
         ON CONFLICT DO NOTHING",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(task_id)
    .bind(asset)
    .bind(grant)
    .bind(run)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    Ok(inserted.rows_affected())
}

pub async fn change_binding(mut f: Flow, agent: &str, input: Binding) -> Result<Value> {
    use Action::*;
    own_agent(&f, agent)?;
    f.require_owner().await?;
    let scope = match (input.action, input.task_id.as_deref()) {
        (Lock | Unlock, Some(id)) => Some((id, task(&mut f, id).await?)),
        (Bind | Unbind, None) => None,
        _ => return Err(Error::Invalid),
    };
    let (asset, run, actual) = authorized(&mut f, &input.asset, &input.digest).await?;
    let target = format!("agents/{agent}/bindings");
    if let Some(old) = f.reserve("skill_binding", &target, &input).await? {
        return f.finish(old).await;
    }
    if actual != input.digest {
        return Err(Error::Stale);
    }
    let a = &f.actor;
    let (status, affected) = match (input.action, scope) {
        (Bind, None) => (
            "bound",
            sqlx::query(
                "INSERT INTO library_bindings
             (workspace_id,group_id,agent_id,membership_epoch,run_id,digest)
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(agent)
            .bind(a.membership_epoch)
            .bind(run)
            .bind(&actual)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?
            .rows_affected(),
        ),
        (Unbind, None) => (
            "unbound",
            sqlx::query(
                "DELETE FROM library_bindings
              WHERE (workspace_id,group_id,agent_id,membership_epoch,run_id)=($1,$2,$3,$4,$5)",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(agent)
            .bind(a.membership_epoch)
            .bind(run)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?
            .rows_affected(),
        ),
        (Lock, Some((id, grant))) => ("locked", lock(&mut f, asset, run, id, grant).await?),
        (Unlock, Some((id, grant))) => (
            "unlocked",
            sqlx::query(
                "DELETE FROM library_task_locks
              WHERE (workspace_id,group_id,agent_id,membership_epoch,run_id,task_id,mail_grant_id)
                  = ($1,$2,$3,$4,$5,$6,$7)",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(agent)
            .bind(a.membership_epoch)
            .bind(run)
            .bind(id)
            .bind(grant)
            .execute(&mut *f.tx)
            .await
            .map_err(db_error)?
            .rows_affected(),
        ),
        _ => return Err(Error::Invalid),
    };
    if affected != 1 {
        return Err(Error::Conflict);
    }
    f.finish(json!({"status":status,"asset_id":asset,"version":input.asset.version}))
        .await
}

// Explicit POST read: never serialize attachment bytes to action receipts.
pub async fn install(mut f: Flow, agent: &str, input: Install) -> Result<Value> {
    own_agent(&f, agent)?;
    f.require_owner().await?;
    task(&mut f, &input.task_id).await?;
    let (id, run, actual) = authorized(&mut f, &input.asset, &input.digest).await?;
    if actual != input.digest {
        return Err(Error::Stale);
    }
    let a = &f.actor;
    let packet: Value = sqlx::query_scalar(
        "SELECT document FROM library_locked
          WHERE (workspace_id,group_id,agent_id,membership_epoch,task_id,run_id,digest)
              = ($1,$2,$3,$4,$5,$6,$7)",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(agent)
    .bind(a.membership_epoch)
    .bind(&input.task_id)
    .bind(run)
    .bind(&actual)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    let candidate: Draft = serde_json::from_value(packet).map_err(|_| Error::Unavailable)?;
    let files = candidate.files(&actual)?;
    f.finish(
        json!({"source_id":"library","asset_id":id,"version":input.asset.version,
                    "task_id":input.task_id,"digest":actual,"executable":false,"files":files}),
    )
    .await
}
