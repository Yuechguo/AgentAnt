use super::{Flow, db_error, number, text};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Memory {
    body: String,
    #[serde(default = "private")]
    scope: String,
}

fn private() -> String {
    "private".into()
}

impl Memory {
    fn validate(&self) -> Result<()> {
        if self.scope != "private" || !text(&self.body, 32768) {
            return Err(Error::Invalid);
        }
        Ok(())
    }
}

pub async fn save_memory(mut f: Flow, input: Memory) -> Result<Value> {
    f.require_owner().await?;
    input.validate()?;
    if let Some(old) = f.reserve("save_memory", "me/memories", &input).await? {
        return f.finish(old).await;
    }
    let a = &f.actor;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO library_memories (workspace_id,group_id,agent_id,membership_epoch,owner_id,body)
         VALUES ($1,$2,$3,$4,$5,$6) RETURNING id",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .bind(&a.owner_id).bind(input.body)
    .fetch_one(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"id":id,"version":1,"status":"private"}))
        .await
}

pub async fn memories(mut f: Flow, after: Option<Uuid>) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let mut rows: Vec<(Uuid, i64)> = sqlx::query_as(
        "SELECT id,version FROM library_memories
          WHERE (workspace_id,group_id,agent_id,membership_epoch,owner_id)=($1,$2,$3,$4,$5)
            AND body IS NOT NULL AND ($6::uuid IS NULL OR id>$6) ORDER BY id LIMIT 51",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(after)
    .fetch_all(&mut *f.tx)
    .await
    .map_err(db_error)?;
    let next = (rows.len() > 50).then(|| rows[49].0);
    rows.truncate(50);
    let items: Vec<_> = rows
        .into_iter()
        .map(|(id, version)| json!({"id":id,"version":version}))
        .collect();
    f.finish(json!({"memories":items,"next_cursor":next})).await
}

pub async fn memory(mut f: Flow, id: Uuid) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let (version, body): (i64, String) = sqlx::query_as(
        "SELECT version,body FROM library_memories
          WHERE (workspace_id,group_id,agent_id,membership_epoch,owner_id,id)=($1,$2,$3,$4,$5,$6)
            AND body IS NOT NULL FOR SHARE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    f.finish(json!({"id":id,"version":version,"scope":"private","body":body}))
        .await
}

// The same row lock orders deriving a new candidate against forgetting the
// source. No personal text needs to enter the group publication code.
pub(super) async fn lock_memory(f: &mut Flow, id: Uuid) -> Result<(i64, bool)> {
    let a = &f.actor;
    sqlx::query_as(
        "SELECT version,body IS NOT NULL FROM library_memories
          WHERE (workspace_id,group_id,agent_id,membership_epoch,owner_id,id)=($1,$2,$3,$4,$5,$6)
          FOR UPDATE",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(id)
    .fetch_optional(&mut *f.tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)
}

pub async fn change_memory(
    mut f: Flow,
    id: Uuid,
    if_match: Option<&str>,
    replacement: Option<Memory>,
) -> Result<Value> {
    f.require_owner().await?;
    let (current, present) = lock_memory(&mut f, id).await?;
    let (operation, status) = if let Some(input) = &replacement {
        input.validate()?;
        ("edit_memory", "private")
    } else {
        ("forget_memory", "forgotten")
    };
    let tag = if_match.ok_or(Error::Stale)?;
    let expected = number(
        tag.strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(tag),
    )?;
    let target = format!("me/memories/{id}");
    if let Some(old) = f
        .reserve(operation, &target, &(expected, &replacement))
        .await?
    {
        return f.finish(old).await;
    }
    if !present {
        return Err(Error::NotFound);
    }
    if current != expected {
        return Err(Error::Stale);
    }
    let a = &f.actor;
    let version: i64 = sqlx::query_scalar(
        "UPDATE library_memories SET version=version+1,body=$7
          WHERE (workspace_id,group_id,agent_id,membership_epoch,owner_id,id)=($1,$2,$3,$4,$5,$6)
          RETURNING version",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(&a.owner_id)
    .bind(id)
    .bind(replacement.map(|x| x.body))
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    sqlx::query(
        "UPDATE library_versions SET document=NULL,state='withdrawn',recommended=false
          WHERE workspace_id=$1 AND group_id=$2 AND memory_id=$3 AND state<>'withdrawn'",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(id)
    .execute(&mut *f.tx)
    .await
    .map_err(db_error)?;
    f.finish(json!({"id":id,"version":version,"status":status}))
        .await
}
