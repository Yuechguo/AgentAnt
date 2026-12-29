//! Authorization, replay and commit boundary shared by the v1 extension routes.
//! A failed operation drops its transaction, including any reservation.

use crate::{Database, Principal, Tx, db_error};
pub use ant_application::{AssetRef, identifier as valid_id};
use ant_application::{Error, Hash, Result, SessionKey};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

// Writes and lookups must use the same exact address. Do not normalize
// malformed paths or report them as an unknown operation.
fn action_target_hash(operation: &str, target: &str) -> Result<Hash> {
    if !valid_id(operation) || target.len() > 1024 || !target.split('/').all(valid_id) {
        return Err(Error::Invalid);
    }
    Ok(Sha256::digest(target).into())
}

#[derive(Clone, Copy)]
pub enum Scope<'a> {
    Current,
    Group(&'a str),
    Mail(&'a str),
    Support(&'a str),
    Snapshot(&'a str),
}

pub struct Flow {
    pub(crate) tx: Tx,
    pub(crate) actor: Principal,
    pub(crate) policy_rev: i64,
    pub(crate) session_id: Uuid,
    pub(crate) device_id: String,
    pub(crate) request_id: Uuid,
    owner: Option<SessionKey>,
    key: Option<Hash>,
    reserved: bool,
    temporary: bool,
}

impl Database {
    pub async fn flow(
        &self,
        session: &SessionKey,
        owner: Option<SessionKey>,
        key: Option<Hash>,
        request_id: Uuid,
        scope: Scope<'_>,
    ) -> Result<Flow> {
        let temporary = session.signer().is_some();
        if temporary && (!matches!(scope, Scope::Mail(_)) || owner.is_some()) {
            return Err(Error::Forbidden);
        }
        let (mut tx, view) = self
            .session_view(
                session,
                matches!(scope, Scope::Support(_)),
                matches!(scope, Scope::Snapshot(_)),
            )
            .await?;
        let actor = view.subject;
        if let Scope::Group(g) | Scope::Mail(g) | Scope::Support(g) | Scope::Snapshot(g) = scope {
            actor.check_group(g)?;
        }
        let (session_id, device_id) = if temporary {
            // One non-transferable device per binding; no parent login.
            (actor.view_id, actor.view_id.to_string())
        } else {
            sqlx::query_as(
                "SELECT session_id,coalesce(l.device_id,s.session_id::text)
                 FROM current_sessions s LEFT JOIN current_logins l USING (workspace_id,login_id)
                 WHERE s.token_hash=$1",
            )
            .bind(session.digest())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Unauthenticated)?
        };
        Ok(Flow {
            tx,
            actor,
            policy_rev: view.policy_rev,
            session_id,
            device_id,
            request_id,
            owner,
            key,
            reserved: false,
            temporary,
        })
    }
}

impl Flow {
    // Used only behind the service-bound runtime API. A workload token never
    // enters current_sessions and cannot supply an Owner confirmation.
    pub(crate) fn delegated(
        tx: Tx,
        actor: Principal,
        policy_rev: i64,
        grant_id: Uuid,
        request_id: Uuid,
        key: Option<Hash>,
    ) -> Self {
        Self {
            tx,
            actor,
            policy_rev,
            session_id: grant_id,
            device_id: grant_id.to_string(),
            request_id,
            owner: None,
            key,
            reserved: false,
            temporary: false,
        }
    }

    /// A proof issued to a different person is never an approval, even if
    /// they are a group administrator or know the pending object ID.
    pub(crate) async fn require_owner(&mut self) -> Result<()> {
        let digest = self.owner.as_ref().ok_or(Error::Forbidden)?.digest();
        sqlx::query(
            "SELECT FROM current_logins WHERE workspace_id=$1 AND owner_id=$2
               AND token_hash=$3 FOR SHARE",
        )
        .bind(&self.actor.workspace_id)
        .bind(&self.actor.owner_id)
        .bind(digest)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
        Ok(())
    }

    /// Persist only the provisioning identity, never the login or bearer.
    /// The approval may outlive a device, but not revocation at the issuer mapping.
    pub(crate) async fn automation_owner(&mut self) -> Result<Option<Uuid>> {
        self.require_owner().await?;
        let mapping = sqlx::query_scalar::<_, Option<Uuid>>(
            "SELECT federation_id FROM owner_logins
             WHERE workspace_id=$1 AND owner_id=$2 AND token_hash=$3",
        )
        .bind(&self.actor.workspace_id)
        .bind(&self.actor.owner_id)
        .bind(self.owner.as_ref().ok_or(Error::Forbidden)?.digest())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
        lock_mapping(&mut self.tx, mapping).await?;
        Ok(mapping)
    }

    pub(crate) async fn require_admin(&mut self) -> Result<()> {
        self.require_owner().await?;
        sqlx::query(
            "SELECT FROM current_members WHERE workspace_id=$1 AND group_id=$2
               AND owner_id=$3 AND role='owner' FOR SHARE",
        )
        .bind(&self.actor.workspace_id)
        .bind(&self.actor.group_id)
        .bind(&self.actor.owner_id)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Forbidden)?;
        Ok(())
    }

    pub(crate) async fn require_task(&mut self, task_id: &str) -> Result<Uuid> {
        if self.temporary {
            return Err(Error::Forbidden);
        }
        let a = &self.actor;
        sqlx::query_scalar(
            "SELECT mail_grant_id FROM task_agents WHERE workspace_id=$1 AND group_id=$2
               AND agent_id=$3 AND membership_epoch=$4 AND task_id=$5
               AND mail_grant_id IS NOT NULL FOR SHARE",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(task_id)
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)
    }

    pub(crate) async fn check_assets(
        &mut self,
        refs: &[AssetRef],
        readers: &[String],
    ) -> Result<()> {
        let mut audience = readers.to_vec();
        audience.push(self.actor.agent_id.clone());
        check_assets(&mut self.tx, &self.actor, refs, &audience, None).await
    }

    pub(crate) async fn reserve(
        &mut self,
        operation: &str,
        target: &str,
        intent: &impl Serialize,
    ) -> Result<Option<Value>> {
        if self.reserved {
            return Err(Error::Invalid);
        }
        let key = self.key.ok_or(Error::Invalid)?;
        let target = action_target_hash(operation, target)?;
        let canonical = serde_json::to_value(intent).map_err(|_| Error::Invalid)?;
        let digest = Sha256::digest(canonical.to_string());
        let a = &self.actor;
        let first = sqlx::query(
            "INSERT INTO action_receipts
             (workspace_id,group_id,agent_id,membership_epoch,operation,target_hash,key_hash,
              request_hash,request_id) VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
             ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch,operation,target_hash,key_hash)
             DO NOTHING",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .bind(operation).bind(&target[..]).bind(key.as_slice()).bind(&digest[..]).bind(self.request_id)
        .execute(&mut *self.tx).await.map_err(db_error)?;
        if first.rows_affected() == 1 {
            self.reserved = true;
            return Ok(None);
        }
        let (same, fresh, result) = sqlx::query_as::<_, (bool, bool, Value)>(
            "SELECT request_hash=$8,retry_until>clock_timestamp(),result FROM action_receipts
             WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
               AND operation=$5 AND target_hash=$6 AND key_hash=$7 FOR SHARE",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(operation)
        .bind(&target[..])
        .bind(key.as_slice())
        .bind(&digest[..])
        .fetch_one(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if !same {
            return Err(Error::KeyConflict);
        }
        if !fresh {
            return Err(Error::Expired);
        }
        Ok(Some(result))
    }

    /// Operation lookup cannot bypass an object's current access policy by
    /// reading the earlier response. Only the fact of commit is disclosed.
    pub async fn resolve(mut self, operation: &str, target: &str) -> Result<Value> {
        if self.temporary && !matches!(operation, "inbox_offset" | "delivery_receipt") {
            return Err(Error::Forbidden);
        }
        let target = action_target_hash(operation, target)?;
        let a = &self.actor;
        let exists: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM action_receipts WHERE workspace_id=$1 AND group_id=$2
                AND agent_id=$3 AND membership_epoch=$4 AND operation=$5 AND target_hash=$6
                AND key_hash=$7 AND result IS NOT NULL)",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(operation)
        .bind(&target[..])
        .bind(self.key.ok_or(Error::Invalid)?.as_slice())
        .fetch_one(&mut *self.tx)
        .await
        .map_err(db_error)?;
        self.finish(json!({"status":if exists {"committed"} else {"unknown"}}))
            .await
    }

    pub(crate) async fn finish(mut self, value: Value) -> Result<Value> {
        if self.reserved {
            let audit = sqlx::query(
                "WITH done AS (
                    UPDATE action_receipts SET result=$2 WHERE request_id=$1 AND result IS NULL
                    RETURNING request_id,workspace_id,group_id,agent_id,membership_epoch,operation,target_hash
                 ) INSERT INTO audit_events
                   (request_id,workspace_id,group_id,agent_id,membership_epoch,operation,target,object_id)
                 SELECT request_id,workspace_id,group_id,agent_id,membership_epoch,operation,
                        encode(target_hash,'hex'),request_id::text FROM done",
            )
            .bind(self.request_id).bind(&value)
            .execute(&mut *self.tx).await.map_err(db_error)?;
            if audit.rows_affected() != 1 {
                return Err(Error::Unavailable);
            }
        }
        if self.temporary {
            crate::signed::still_live(&mut self.tx, self.actor.view_id).await?;
        }
        self.tx.commit().await.map_err(db_error)?;
        Ok(value)
    }

    pub async fn whoami(self) -> Result<Value> {
        let a = &self.actor;
        let data = json!({"workspace_id":a.workspace_id,"group_id":a.group_id,
            "agent_id":a.agent_id,"owner_id":a.owner_id,"membership_epoch":a.membership_epoch,
            "view_id":a.view_id,"session_id":self.session_id,"device_id":self.device_id,
            "policy_rev":self.policy_rev});
        self.finish(data).await
    }

    pub async fn audit(mut self) -> Result<Value> {
        self.require_owner().await?;
        let a = &self.actor;
        let events: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('operation',operation,'request_id',request_id,'at',created_at)
             FROM audit_events WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
               AND membership_epoch=$4 ORDER BY created_at DESC,request_id LIMIT 100",
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(&a.agent_id).bind(a.membership_epoch)
        .fetch_all(&mut *self.tx).await.map_err(db_error)?;
        self.finish(json!({"events":events})).await
    }
}

pub(crate) async fn lock_mapping(tx: &mut Tx, mapping: Option<Uuid>) -> Result<()> {
    if let Some(mapping) = mapping {
        sqlx::query(
            "SELECT FROM federated_subjects WHERE mapping_id=$1 AND revoked_at IS NULL FOR SHARE",
        )
        .bind(mapping)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
    }
    Ok(())
}

pub(crate) async fn check_assets(
    tx: &mut Tx,
    a: &Principal,
    refs: &[AssetRef],
    readers: &[String],
    task: Option<&str>,
) -> Result<()> {
    if refs.is_empty() {
        return Ok(());
    }
    if refs.len() > 32
        || readers.len() > 102
        || refs
            .iter()
            .any(|r| !valid_id(&r.asset_id) || !valid_id(&r.source_id) || !valid_id(&r.version))
    {
        return Err(Error::Invalid);
    }
    let denied: bool = sqlx::query_scalar(
        "SELECT EXISTS (
            SELECT FROM jsonb_to_recordset($3) AS r(source_id text,asset_id text,version text)
            CROSS JOIN unnest($4::text[]) p(agent_id)
            WHERE NOT EXISTS (SELECT FROM visible_assets v WHERE v.workspace_id=$1
              AND v.group_id=$2 AND v.agent_id=p.agent_id AND v.source_id=r.source_id
              AND v.asset_id=r.asset_id AND v.version=r.version
              AND (v.task_id IS NULL OR v.task_id=$5)))",
    )
    .bind(&a.workspace_id)
    .bind(&a.group_id)
    .bind(sqlx::types::Json(refs))
    .bind(readers)
    .bind(task)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)?;
    if denied { Err(Error::NotFound) } else { Ok(()) }
}
