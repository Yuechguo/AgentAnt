use super::{
    Account, Database, Device, Error, Hash, REALM, Result, SessionKey, Tx, db_error, fresh_token,
};
use crate::identity::login;
use serde::Serialize;
use serde_json::json;
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Serialize, FromRow)]
pub struct DeviceSession {
    #[serde(flatten)]
    #[sqlx(flatten)]
    device: Device,
    session_id: Uuid,
    expires_at: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    listener: Option<serde_json::Value>,
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Poll {
    Pending,
    WaitingForGroup,
    Denied,
    Ready {
        #[serde(flatten)]
        session: Box<DeviceSession>,
        workspace_id: String,
        owner_id: String,
        login_id: Uuid,
        membership_epoch: i64,
        token: String,
    },
}

#[derive(FromRow)]
struct Approval {
    authorization_id: Uuid,
    #[sqlx(flatten)]
    device: Device,
    owner_id: String,
    join_request_id: Option<Uuid>,
    binding_epoch: Option<i64>,
    expires_at: i64,
}

impl Approval {
    async fn redeem(self, tx: &mut Tx, key: Hash, request: Uuid) -> Result<Poll> {
        // Take the same group fence as ordinary session issuance. A later
        // removal, re-invitation or rebind must not revive this approval.
        sqlx::query(
            "SELECT FROM collaboration_groups WHERE workspace_id=$1 AND group_id=$2 FOR SHARE",
        )
        .bind(REALM)
        .bind(&self.device.group_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Expired)?;
        let epoch = if let Some(id) = self.join_request_id {
            let row = sqlx::query_as::<_, (String, Option<i64>)>(
                "SELECT state,membership_epoch FROM team_join_requests WHERE request_id=$1
                    AND workspace_id=$2 AND group_id=$3 AND owner_id=$4 AND agent_id=$5",
            )
            .bind(id)
            .bind(REALM)
            .bind(&self.device.group_id)
            .bind(&self.owner_id)
            .bind(&self.device.agent_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
            match row {
                Some((state, _)) if state == "pending" => return Ok(Poll::WaitingForGroup),
                Some((state, Some(epoch))) if state == "joined" => epoch,
                _ => return Ok(Poll::Denied),
            }
        } else {
            self.binding_epoch.ok_or(Error::Expired)?
        };
        let binding = sqlx::query(
            "SELECT FROM current_bindings WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                AND owner_id=$4 AND membership_epoch=$5 FOR SHARE",
        )
        .bind(REALM)
        .bind(&self.device.group_id)
        .bind(&self.device.agent_id)
        .bind(&self.owner_id)
        .bind(epoch)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        if binding.is_none() {
            return Ok(Poll::Denied);
        }

        // Preserve the current_sessions and revocation fences without tying
        // the device to an open browser. This parent has no distributed
        // credential: discard its random bearer before inserting its digest.
        let (_, parent) = fresh_token()?;
        let login_id = sqlx::query_scalar(
            "INSERT INTO owner_logins (workspace_id,owner_id,device_id,token_hash,expires_at)
             VALUES ($1,$2,$3,$4,to_timestamp($5)) RETURNING login_id",
        )
        .bind(REALM)
        .bind(&self.owner_id)
        .bind(&self.device.device_id)
        .bind(parent.digest())
        .bind(self.expires_at as f64)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        let (token, secret) = fresh_token()?;
        let session_id = sqlx::query_scalar(
            "INSERT INTO sessions (workspace_id,group_id,agent_id,membership_epoch,token_hash,login_id,expires_at)
             VALUES ($1,$2,$3,$4,$5,$6,to_timestamp($7)) RETURNING session_id",
        )
        .bind(REALM)
        .bind(&self.device.group_id)
        .bind(&self.device.agent_id)
        .bind(epoch)
        .bind(secret.digest())
        .bind(login_id)
        .bind(self.expires_at as f64)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        sqlx::query(
            "UPDATE intranet_devices SET state='issued',session_id=$2,binding_epoch=$3
              WHERE authorization_id=$1 AND expires_at>clock_timestamp() AND granted_until>clock_timestamp()
              RETURNING session_id",
        )
        .bind(self.authorization_id)
        .bind(session_id)
        .bind(epoch)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Expired)?;
        let actor = Account {
            workspace_id: REALM.into(),
            owner_id: self.owner_id,
            login_id: Some(login_id),
            device_id: Some(self.device.device_id.clone()),
            expires_at: self.expires_at,
            federation_id: None,
        };
        let session = DeviceSession {
            device: self.device,
            session_id,
            expires_at: self.expires_at,
            listener: None,
        };
        actor.record_access(tx,"device_session",key,request,json!({
            "authorization_id":self.authorization_id,"membership_epoch":epoch,"session":session,
        })).await?;
        Ok(Poll::Ready {
            session: Box::new(session),
            workspace_id: actor.workspace_id,
            owner_id: actor.owner_id,
            login_id,
            membership_epoch: epoch,
            token,
        })
    }
}

impl Database {
    pub async fn poll_device(&self, code: &str, key: Hash, request: Uuid) -> Result<Poll> {
        if code.len() != 64
            || !code
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::Invalid);
        }
        let secret = SessionKey::from_bearer(code)?;
        let state: Option<String> = sqlx::query_scalar(
            "SELECT state FROM intranet_devices WHERE device_hash=$1 AND expires_at>clock_timestamp()",
        )
        .bind(secret.digest())
        .fetch_optional(&self.0)
        .await
        .map_err(db_error)?;
        match state.as_deref() {
            Some("pending") => return Ok(Poll::Pending),
            Some("denied") => return Ok(Poll::Denied),
            Some("approved" | "waiting_for_group") => (),
            _ => return Err(Error::Expired),
        }
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let approval = sqlx::query_as::<_,Approval>(
            "SELECT authorization_id,device_id,agent_id,group_id,owner_id,join_request_id,binding_epoch,
                    floor(extract(epoch FROM granted_until))::bigint AS expires_at
               FROM intranet_devices WHERE device_hash=$1 AND expires_at>clock_timestamp()
                AND state IN ('approved','waiting_for_group') AND granted_until>clock_timestamp()
              FOR UPDATE",
        )
        .bind(secret.digest())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Expired)?;
        let result = approval.redeem(&mut tx, key, request).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(result)
    }

    pub async fn device_sessions(&self, key: &SessionKey) -> Result<Vec<DeviceSession>> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, key).await?.ok_or(Error::Unauthenticated)?;
        let devices = sqlx::query_as(
            "SELECT d.device_id,d.group_id,d.agent_id,d.session_id,
                    floor(extract(epoch FROM s.expires_at))::bigint AS expires_at,
                    CASE WHEN p.approval_id IS NOT NULL THEN jsonb_build_object(
                        'approval_id',p.approval_id,'from_agent_id',p.sender_id,
                        'max_replies_per_hour',p.hourly_calls) END AS listener
               FROM intranet_devices d JOIN current_sessions s USING (workspace_id,session_id,group_id,agent_id)
               JOIN collaboration_groups g USING (workspace_id,group_id)
               JOIN current_bindings b ON (b.workspace_id,b.group_id,b.agent_id,b.owner_id,b.membership_epoch)=
                   (d.workspace_id,d.group_id,d.agent_id,d.owner_id,s.membership_epoch)
               LEFT JOIN mail_automation p ON (p.workspace_id,p.group_id,p.agent_id,p.membership_epoch)=
                   (d.workspace_id,d.group_id,d.agent_id,s.membership_epoch)
                   AND p.listener_request IS NOT NULL AND s.session_id=ANY(p.runtime_sessions)
                   AND p.stopped_at IS NULL AND p.expires_at>clock_timestamp() AND p.policy_rev=g.policy_rev
              WHERE d.workspace_id=$1 AND d.owner_id=$2 ORDER BY s.expires_at,d.session_id",
        )
        .bind(actor.workspace_id)
        .bind(actor.owner_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(devices)
    }

    pub async fn disconnect_device(&self, key: &SessionKey, request: Uuid) -> Result<()> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let (session, owner) = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT s.session_id,d.owner_id FROM current_sessions s
               JOIN intranet_devices d USING (workspace_id,session_id,group_id,agent_id)
              WHERE s.token_hash=$1 AND d.state='issued' FOR UPDATE OF s",
        )
        .bind(key.digest())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        let actor = Account {
            workspace_id: REALM.into(),
            owner_id: owner,
            login_id: None,
            device_id: None,
            expires_at: 0,
            federation_id: None,
        };
        actor.revoke_session(&mut tx, session, request).await?;
        tx.commit().await.map_err(db_error)?;
        self.wake_after_revocation().await;
        Ok(())
    }
}
