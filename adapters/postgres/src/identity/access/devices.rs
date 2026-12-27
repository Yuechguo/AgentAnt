mod redemption;

use super::{Account, Database, Error, Hash, REALM, Result, Tx, db_error};
use crate::identity::{fresh_token, lock_account};
use ant_application::{SessionKey, identifier, identity::Receipt};
pub use redemption::{DeviceSession, Poll};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use uuid::Uuid;

#[derive(Deserialize, Serialize, FromRow)]
#[serde(deny_unknown_fields)]
pub struct Device {
    device_id: String,
    agent_id: String,
    group_id: String,
}

#[derive(Serialize)]
pub struct Ticket {
    user_code: String,
    device_code: String,
    expires_at: i64,
    interval_seconds: u32,
}

#[derive(Deserialize, Serialize, PartialEq, Clone, Copy)]
#[serde(rename_all = "snake_case")]
enum Action {
    Connect,
    Bind,
    Accept,
    Request,
    Create,
}

#[derive(Serialize)]
pub struct DeviceReview {
    user_code: String,
    #[serde(flatten)]
    device: Device,
    expires_at: i64,
    registered: bool,
    action: Action,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    user_code: String,
    action: Action,
    approve: bool,
    ttl_seconds: Option<i64>,
}

#[derive(FromRow)]
struct Challenge {
    authorization_id: Uuid,
    #[sqlx(flatten)]
    device: Device,
    deadline: i64,
    reviewed_by: Option<Uuid>,
    preview_hash: Option<Vec<u8>>,
}

#[derive(Serialize)]
struct Preview {
    action: Action,
    registered: bool,
    invitation: Option<Uuid>,
    owner_epoch: Option<i64>,
    binding_epoch: Option<i64>,
}

impl Preview {
    fn digest(&self) -> Result<Hash> {
        Ok(Sha256::digest(serde_json::to_vec(self).map_err(|_| Error::Unavailable)?).into())
    }
}

impl Account {
    async fn challenge(&self, tx: &mut Tx, code: &str) -> Result<Challenge> {
        if code.len() != 12
            || !code
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_lowercase())
        {
            return Err(Error::Invalid);
        }
        sqlx::query_as(
            "SELECT authorization_id,device_id,agent_id,group_id,reviewed_by,preview_hash,
                    floor(extract(epoch FROM expires_at))::bigint AS deadline
               FROM intranet_devices WHERE user_hash=$1 AND state='pending'
                AND (owner_id IS NULL OR owner_id=$2) AND expires_at>clock_timestamp()
              FOR UPDATE",
        )
        .bind(Sha256::digest(code).as_slice())
        .bind(&self.owner_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)
    }

    // Re-evaluate under the group lock at confirmation. Even a replacement
    // invitation or a changed epoch requires another human preview.
    async fn preview(&self, tx: &mut Tx, device: &Device) -> Result<Preview> {
        let agent_owner: Option<String> =
            sqlx::query_scalar("SELECT owner_id FROM agents WHERE workspace_id=$1 AND agent_id=$2")
                .bind(REALM)
                .bind(&device.agent_id)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?;
        if agent_owner
            .as_ref()
            .is_some_and(|owner| *owner != self.owner_id)
        {
            return Err(Error::IdentityConflict);
        }
        let mut next = Preview {
            action: Action::Create,
            registered: agent_owner.is_some(),
            invitation: None,
            owner_epoch: None,
            binding_epoch: None,
        };
        let Some(support) = sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS (SELECT FROM support_groups WHERE workspace_id=$1 AND group_id=$2)
               FROM collaboration_groups WHERE workspace_id=$1 AND group_id=$2 FOR UPDATE",
        )
        .bind(REALM)
        .bind(&device.group_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        else {
            return Ok(next);
        };
        if support {
            return Err(Error::Forbidden);
        }
        if let Some((epoch, _)) = self.member(tx, &device.group_id).await? {
            next.owner_epoch = Some(epoch);
            next.binding_epoch = sqlx::query_scalar(
                "SELECT membership_epoch FROM current_bindings
                  WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 AND agent_id=$4",
            )
            .bind(REALM)
            .bind(&device.group_id)
            .bind(&self.owner_id)
            .bind(&device.agent_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
            next.action = if next.binding_epoch.is_some() {
                Action::Connect
            } else {
                Action::Bind
            };
        } else {
            next.invitation = sqlx::query_scalar(
                "SELECT invitation_id FROM invitations WHERE workspace_id=$1 AND group_id=$2 AND user_id=$3
                  AND closed_at IS NULL AND expires_at>clock_timestamp()",
            )
            .bind(REALM)
            .bind(&device.group_id)
            .bind(&self.owner_id)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?;
            next.action = if next.invitation.is_some() {
                Action::Accept
            } else {
                Action::Request
            };
        }
        Ok(next)
    }

    async fn approve(
        &self,
        tx: &mut Tx,
        challenge: &Challenge,
        action: Action,
    ) -> Result<(Option<i64>, Option<Uuid>)> {
        let device = &challenge.device;
        let preview = self.preview(tx, device).await?;
        if preview.action != action
            || preview.action == Action::Create
            || challenge.preview_hash.as_deref() != Some(preview.digest()?.as_slice())
        {
            return Err(Error::IdentityConflict);
        }
        if !preview.registered {
            self.register(tx, &device.agent_id).await?;
        }
        if action == Action::Request {
            let id = self
                .request_join(tx, &device.group_id, &device.agent_id)
                .await?;
            return Ok((None, Some(id)));
        }
        if let Some(epoch) = preview.binding_epoch {
            return Ok((Some(epoch), None));
        }
        let Receipt::Joined {
            membership_epoch, ..
        } = self
            .join(tx, &device.group_id, &device.agent_id, preview.invitation)
            .await?
        else {
            return Err(Error::Unavailable);
        };
        Ok((Some(membership_epoch), None))
    }
}

impl Database {
    pub async fn start_device(&self, device: Device, key: Hash) -> Result<Ticket> {
        if !identifier(&device.device_id)
            || !identifier(&device.agent_id)
            || !identifier(&device.group_id)
            || device.group_id == "fde-support"
        {
            return Err(Error::Invalid);
        }
        self.admit_enrollment(-1, 120).await?;
        let user_code = Uuid::new_v4().simple().to_string()[..12].to_ascii_uppercase();
        let (device_code, secret) = fresh_token()?;
        let mut tx = self.0.begin().await.map_err(db_error)?;
        // Bounded collection; audit and revocation records live independently.
        sqlx::query(
            "DELETE FROM intranet_devices WHERE authorization_id IN
                (SELECT authorization_id FROM intranet_devices WHERE expires_at<=clock_timestamp()
                   AND (granted_until IS NULL OR granted_until<=clock_timestamp())
                 ORDER BY expires_at LIMIT 64)",
        )
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        let expires_at = sqlx::query_scalar(
            "INSERT INTO intranet_devices(start_key_hash,user_hash,device_hash,device_id,agent_id,group_id)
             VALUES ($1,$2,$3,$4,$5,$6) ON CONFLICT DO NOTHING
             RETURNING floor(extract(epoch FROM expires_at))::bigint",
        )
        .bind(key.as_slice())
        .bind(Sha256::digest(&user_code).as_slice())
        .bind(secret.digest())
        .bind(device.device_id)
        .bind(device.agent_id)
        .bind(device.group_id)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::KeyConflict)?;
        tx.commit().await.map_err(db_error)?;
        Ok(Ticket {
            user_code,
            device_code,
            expires_at,
            interval_seconds: 2,
        })
    }

    pub async fn review_device(&self, login: &SessionKey, code: String) -> Result<DeviceReview> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = lock_account(&mut tx, login, false).await?;
        let challenge = actor.challenge(&mut tx, &code).await?;
        let preview = actor.preview(&mut tx, &challenge.device).await?;
        sqlx::query(
            "UPDATE intranet_devices SET owner_id=$2,reviewed_by=$3,preview_hash=$4
              WHERE authorization_id=$1 AND expires_at>clock_timestamp() RETURNING authorization_id",
        )
        .bind(challenge.authorization_id)
        .bind(actor.owner_id)
        .bind(actor.login_id)
        .bind(preview.digest()?.as_slice())
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Expired)?;
        tx.commit().await.map_err(db_error)?;
        Ok(DeviceReview {
            user_code: code,
            device: challenge.device,
            expires_at: challenge.deadline,
            action: preview.action,
            registered: preview.registered,
        })
    }

    pub async fn decide_device(
        &self,
        login: &SessionKey,
        decision: Decision,
        key: Hash,
        request: Uuid,
    ) -> Result<&'static str> {
        let ttl = decision.ttl_seconds.unwrap_or(3600);
        if !matches!(ttl, 3600 | 604800) {
            return Err(Error::Invalid);
        }
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = lock_account(&mut tx, login, false).await?;
        let challenge = actor.challenge(&mut tx, &decision.user_code).await?;
        if challenge.reviewed_by != actor.login_id {
            return Err(Error::Forbidden);
        }
        let (epoch, join) = if decision.approve {
            actor.approve(&mut tx, &challenge, decision.action).await?
        } else {
            (None, None)
        };
        let status = match (decision.approve, join) {
            (false, _) => "denied",
            (true, Some(_)) => "waiting_for_group",
            (true, None) => "approved",
        };
        sqlx::query(
            "UPDATE intranet_devices SET state=$2,binding_epoch=$3,join_request_id=$4,
                    granted_until=CASE WHEN $2<>'denied' THEN clock_timestamp()+make_interval(secs=>$5) END
              WHERE authorization_id=$1 AND state='pending' AND expires_at>clock_timestamp()
              RETURNING authorization_id",
        )
        .bind(challenge.authorization_id)
        .bind(status)
        .bind(epoch)
        .bind(join)
        .bind(ttl as f64)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Expired)?;
        actor.record_access(&mut tx, "device_decision", key, request, json!({
            "authorization_id": challenge.authorization_id, "status":status, "device":challenge.device,
            "action":decision.action, "ttl_seconds":ttl, "join_request_id":join, "membership_epoch":epoch,
        })).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(status)
    }
}
