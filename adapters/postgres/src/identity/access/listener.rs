//! The human chooses an exact rule. Only the approved device may load it.
//! Delivery leases still check the live sender, group revision and budget.

use super::{Database, Error, Hash, Result, db_error};
use crate::identity::lock_account;
use ant_application::{SessionKey, identifier};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ListenerRule {
    session_id: Uuid,
    from_agent_id: String,
    max_replies_per_hour: i32,
    request: String,
    answer: String,
}

impl Database {
    pub async fn allow_listener(
        &self,
        login: &SessionKey,
        rule: ListenerRule,
        key: Hash,
        request: Uuid,
    ) -> Result<Uuid> {
        let literal = |s: &str| !s.trim().is_empty() && !s.contains('\0') && s.len() <= 1024;
        if !identifier(&rule.from_agent_id)
            || !(1..=100).contains(&rule.max_replies_per_hour)
            || !literal(&rule.request)
            || !literal(&rule.answer)
        {
            return Err(Error::Invalid);
        }
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = lock_account(&mut tx, login, false).await?;
        let id = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT public.allow_device_listener($1,$2,$3,$4,$5,$6)",
        )
        .bind(login.digest())
        .bind(rule.session_id)
        .bind(&rule.from_agent_id)
        .bind(rule.request)
        .bind(rule.answer)
        .bind(rule.max_replies_per_hour)
        .fetch_one(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::IdentityConflict)?;
        let metadata = json!({
            "approval_id":id, "session_id":rule.session_id, "from_agent_id":rule.from_agent_id,
            "max_replies_per_hour":rule.max_replies_per_hour,
        });
        actor
            .record_access(&mut tx, "allow_listener", key, request, metadata)
            .await?;
        tx.commit().await.map_err(db_error)?;
        Ok(id)
    }

    pub async fn stop_listener(
        &self,
        login: &SessionKey,
        id: Uuid,
        key: Hash,
        request: Uuid,
    ) -> Result<()> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = lock_account(&mut tx, login, false).await?;
        sqlx::query(
            "UPDATE mail_automation SET stopped_at=clock_timestamp()
              WHERE workspace_id=$1 AND owner_id=$2 AND approval_id=$3 AND stopped_at IS NULL
                AND listener_request IS NOT NULL RETURNING approval_id",
        )
        .bind(&actor.workspace_id)
        .bind(&actor.owner_id)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        actor
            .record_access(
                &mut tx,
                "stop_listener",
                key,
                request,
                json!({"approval_id":id}),
            )
            .await?;
        tx.commit().await.map_err(db_error)
    }

    pub async fn listener_policy(&self, session: &SessionKey) -> Result<Value> {
        let (mut tx, _) = self.authenticated(session).await?;
        let policy = sqlx::query_scalar(
            "SELECT jsonb_build_object('workspace_id',p.workspace_id,'owner_id',p.owner_id,
                       'group_id',p.group_id,'agent_id',p.agent_id,'membership_epoch',p.membership_epoch,
                       'max_replies_per_hour',p.hourly_calls,'rules',jsonb_build_array(jsonb_build_object(
                          'from_agent_id',p.sender_id,'request',p.listener_request,'answer',p.listener_answer)))
               FROM current_sessions s JOIN mail_automation p USING (workspace_id,group_id,agent_id,membership_epoch)
               JOIN collaboration_groups g USING (workspace_id,group_id)
               JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)
                   =(p.workspace_id,p.group_id,p.sender_id,p.sender_epoch)
              WHERE s.token_hash=$1 AND s.session_id=ANY(p.runtime_sessions)
                AND p.listener_request IS NOT NULL AND p.stopped_at IS NULL
                AND p.expires_at>clock_timestamp() AND p.policy_rev=g.policy_rev FOR SHARE OF p",
        )
        .bind(session.digest())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
        tx.commit().await.map_err(db_error)?;
        Ok(policy)
    }
}
