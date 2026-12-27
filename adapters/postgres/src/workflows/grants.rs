use super::participant;
use crate::{
    Database, db_error,
    flow::{Flow, lock_mapping},
    registry,
};
use ant_application::{Error, Hash, Result, SessionKey};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    service_id: Uuid,
    ttl_seconds: i32,
    max_calls: i32,
}

pub async fn grant(mut f: Flow, input: Grant) -> Result<Value> {
    let mapping = f.automation_owner().await?;
    if !(60..=604800).contains(&input.ttl_seconds) || !(1..=1000).contains(&input.max_calls) {
        return Err(Error::Invalid);
    }
    let service = registry::owned(&mut f.tx, &f.actor, input.service_id).await?;
    if service.mode != "delegated" {
        return Err(Error::Forbidden);
    }
    if let Some(old) = f.reserve("runtime_grant", "runtime/grants", &input).await? {
        return f.finish(old).await;
    }
    let token = format!(
        "aart_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    let credential = SessionKey::from_bearer(&token)?;
    let a = &f.actor;
    let (grant_id, expires_at) = sqlx::query_as::<_, (Uuid, i64)>(
        "INSERT INTO runtime_grants(workspace_id,group_id,agent_id,membership_epoch,
                  service_id,token_hash,max_calls,expires_at,federation_id)
         VALUES($1,$2,$3,$4,$5,$6,$7,clock_timestamp()+$8::int*interval '1 second',$9)
         RETURNING grant_id,floor(extract(epoch FROM expires_at))::bigint",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(&a.agent_id)
    .bind(a.membership_epoch)
    .bind(input.service_id)
    .bind(credential.digest())
    .bind(input.max_calls)
    .bind(input.ttl_seconds)
    .bind(mapping)
    .fetch_one(&mut *f.tx)
    .await
    .map_err(db_error)?;
    // The sole secret-bearing response is constructed AFTER committing the
    // metadata-only receipt. Replaying the original key never mints a token.
    let mut result = f
        .finish(json!({"grant_id":grant_id,"service_id":input.service_id,
                 "expires_at":expires_at,"max_calls":input.max_calls}))
        .await?;
    result["token"] = json!(token);
    Ok(result)
}

pub async fn grants(mut f: Flow) -> Result<Value> {
    f.require_owner().await?;
    let a = &f.actor;
    let grants: Vec<Value> = sqlx::query_scalar(
        "SELECT jsonb_build_object('grant_id',grant_id,'service_id',service_id,
             'max_calls',max_calls,'used_calls',used,'expires_at',floor(extract(epoch FROM expires_at))::bigint)
         FROM runtime_grants WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
            AND membership_epoch=$4 AND revoked_at IS NULL AND expires_at>clock_timestamp()
         ORDER BY expires_at DESC,grant_id LIMIT 100",
    )
    .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_all(&mut *f.tx).await.map_err(db_error)?;
    f.finish(json!({"grants":grants})).await
}

pub async fn revoke(mut f: Flow, grant: Uuid) -> Result<Value> {
    f.require_owner().await?;
    if let Some(old) = f
        .reserve("runtime_revoke", &format!("runtime/grants/{grant}"), &grant)
        .await?
    {
        return f.finish(old).await;
    }
    let a = &f.actor;
    sqlx::query(
        "UPDATE runtime_grants SET revoked_at=coalesce(revoked_at,clock_timestamp())
          WHERE grant_id=$1 AND workspace_id=$2 AND group_id=$3 AND agent_id=$4 AND membership_epoch=$5
          RETURNING grant_id",
    ).bind(grant).bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
    .fetch_optional(&mut *f.tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
    f.finish(json!({"grant_id":grant,"status":"revoked"})).await
}

/// This wrapper is intentionally not convertible back to a public Flow.
/// Only the heartbeat, queue, leased input and action handlers accept it.
pub struct Runtime {
    pub(super) f: Flow,
    pub(super) service: registry::Service,
    pub(super) delegated: bool,
    pub(super) expires_at: i64,
}

impl Database {
    pub async fn delegated_runtime(
        &self,
        token: &SessionKey,
        group: &str,
        service_id: Uuid,
        request_id: Uuid,
        key: Option<Hash>,
    ) -> Result<Runtime> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let (workspace, agent, epoch, grant, policy_rev, expires_at, mapping) =
            sqlx::query_as::<_, (String, String, i64, Uuid, i64, i64, Option<Uuid>)>(
                "SELECT g.workspace_id,g.agent_id,g.membership_epoch,g.grant_id,c.policy_rev,
                      floor(extract(epoch FROM g.expires_at))::bigint,g.federation_id
                 FROM runtime_grants g JOIN collaboration_groups c USING(workspace_id,group_id)
                 WHERE g.token_hash=$1 AND g.group_id=$2 AND g.service_id=$3
                   AND g.revoked_at IS NULL AND g.expires_at>clock_timestamp()
                 FOR SHARE OF c FOR UPDATE OF g",
            )
            .bind(token.digest())
            .bind(group)
            .bind(service_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Unauthenticated)?;
        lock_mapping(&mut tx, mapping).await?;
        let actor = participant(&mut tx, &workspace, group, &agent, epoch).await?;
        let service = registry::owned(&mut tx, &actor, service_id).await?;
        if service.mode != "delegated" {
            return Err(Error::Forbidden);
        }
        let f = Flow::delegated(tx, actor, policy_rev, grant, request_id, key);
        Ok(Runtime {
            f,
            service,
            delegated: true,
            expires_at,
        })
    }
}

impl Runtime {
    pub async fn session(mut f: Flow, id: Uuid) -> Result<Self> {
        let service = registry::owned(&mut f.tx, &f.actor, id).await?;
        let expires_at = sqlx::query_scalar(
            "SELECT floor(extract(epoch FROM expires_at))::bigint FROM current_sessions WHERE session_id=$1",
        ).bind(f.session_id).fetch_optional(&mut *f.tx).await.map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        Ok(Self {
            f,
            service,
            delegated: false,
            expires_at,
        })
    }

    pub(super) async fn debit(&mut self) -> Result<()> {
        if self.delegated {
            sqlx::query(
                "UPDATE runtime_grants SET used=used+1 WHERE grant_id=$1 AND used<max_calls
                   AND revoked_at IS NULL AND expires_at>clock_timestamp() RETURNING used",
            )
            .bind(self.f.session_id)
            .fetch_optional(&mut *self.f.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Limited)?;
        }
        Ok(())
    }

    pub async fn heartbeat(self, input: registry::Heartbeat) -> Result<Value> {
        let mut value = registry::heartbeat(self.f, self.service.service_id, input).await?;
        value["mode"] = json!(self.service.mode);
        Ok(value)
    }
}
