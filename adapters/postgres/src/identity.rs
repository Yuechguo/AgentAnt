//! The upstream proof, Owner login and group session are distinct credentials.
//! The intranet portal also supports narrowly scoped, human-approved actions.

pub mod access;
mod federation;
mod membership;
mod portal;
pub mod quick;

use super::{Database, Tx, db_error};
use ant_application::{
    Error, Hash, Result, SessionKey,
    identity::{
        Action, Command, Credential, Groups, IdentityStore, Intent, Invitation, Membership,
        Outcome, Receipt,
    },
    reads::Binding,
};
use async_trait::async_trait;
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

#[derive(FromRow)]
struct Account {
    workspace_id: String,
    owner_id: String,
    // Absent only when exchanging a proof for a login.
    login_id: Option<Uuid>,
    device_id: Option<String>,
    expires_at: i64,
    // Set only by a verified external exchange, not by the HTTP caller.
    federation_id: Option<Uuid>,
}

#[derive(FromRow)]
struct Previous {
    request_hash: Vec<u8>,
    result: Json<Receipt>,
    replayable: bool,
    retained: bool,
}

async fn login(tx: &mut Tx, key: &SessionKey) -> Result<Option<Account>> {
    sqlx::query_as(
        "SELECT workspace_id,owner_id,login_id,device_id,NULL::uuid AS federation_id,
                floor(extract(epoch FROM expires_at))::bigint AS expires_at
           FROM current_logins WHERE token_hash=$1 FOR SHARE",
    )
    .bind(key.digest())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)
}

/// Serialize control writes for one owner, including concurrent devices.
/// Revalidate the credential *after* acquiring the lock to fence a waiting logout.
async fn lock_account(tx: &mut Tx, key: &SessionKey, proof: bool) -> Result<Account> {
    let selector = if proof {
        "SELECT FROM people p JOIN login_proofs l USING (workspace_id,owner_id)
          WHERE l.token_hash=$1 AND p.active FOR NO KEY UPDATE OF p"
    } else {
        "SELECT FROM people p JOIN owner_logins l USING (workspace_id,owner_id)
          WHERE l.token_hash=$1 AND p.active FOR NO KEY UPDATE OF p"
    };
    sqlx::query(selector)
        .bind(key.digest())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
    if !proof {
        return login(tx, key).await?.ok_or(Error::Unauthenticated);
    }
    sqlx::query_as(
        "SELECT workspace_id,owner_id,NULL::uuid AS login_id,NULL::text AS device_id,NULL::uuid AS federation_id,
                floor(extract(epoch FROM expires_at))::bigint AS expires_at
           FROM login_proofs WHERE token_hash=$1 AND expires_at>clock_timestamp()",
    )
    .bind(key.digest())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Unauthenticated)
}

#[async_trait]
impl IdentityStore for Database {
    async fn apply_as(&self, credential: Credential, intent: Intent) -> Result<Outcome> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let command = intent.command();
        let actor = match credential {
            Credential::Local(key) => {
                lock_account(&mut tx, &key, matches!(command, Command::Login { .. })).await?
            }
            Credential::Introspected {
                issuer,
                subject_hash,
                expires_at,
            } => {
                if !matches!(command, Command::Login { .. }) {
                    return Err(Error::Unauthenticated);
                }
                federation::lock_subject(&mut tx, &issuer, subject_hash, expires_at).await?
            }
        };
        if let Some(receipt) = actor
            .previous(
                &mut tx,
                command.name(),
                intent.key_hash,
                Some(intent.request_hash),
            )
            .await?
        {
            tx.commit().await.map_err(db_error)?;
            return Ok(receipt.into());
        }

        let outcome = match command {
            Command::Login { device_id } => actor.issue_login(&mut tx, device_id).await?,
            Command::Logout { login_id } => actor
                .logout(&mut tx, *login_id, intent.request_id)
                .await?
                .into(),
            Command::RevokeSession { session_id } => actor
                .revoke_session(&mut tx, *session_id, intent.request_id)
                .await?
                .into(),
            Command::IssueSession {
                group_id,
                agent_id,
                device_id,
            } => {
                actor
                    .issue_session(&mut tx, group_id, agent_id, device_id)
                    .await?
            }
            Command::RegisterAgent { agent_id } => actor.register(&mut tx, agent_id).await?.into(),
            Command::CreateGroup { group_id } => actor.create(&mut tx, group_id).await?.into(),
            Command::Invite { group_id, user_id } => {
                actor.invite(&mut tx, group_id, user_id).await?.into()
            }
            Command::Join {
                group_id,
                agent_id,
                invitation_id,
            } => actor
                .join(&mut tx, group_id, agent_id, *invitation_id)
                .await?
                .into(),
            Command::RemoveMember { group_id, user_id } => actor
                .remove(&mut tx, group_id, user_id, intent.request_id)
                .await?
                .into(),
            Command::DisableAgent { group_id, agent_id } => actor
                .disable(&mut tx, group_id, agent_id, intent.request_id)
                .await?
                .into(),
        };
        // Immutable control-plane audit and idempotency receipt, committed with
        // the mutation. Only the first HTTP response may contain a bearer.
        sqlx::query(
            "INSERT INTO identity_events
               (workspace_id,owner_id,action,key_hash,request_hash,request_id,result)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(&actor.workspace_id)
        .bind(&actor.owner_id)
        .bind(command.name())
        .bind(intent.key_hash.as_slice())
        .bind(intent.request_hash.as_slice())
        .bind(intent.request_id)
        .bind(Json(&outcome.receipt))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        if matches!(
            command,
            Command::Logout { .. }
                | Command::RevokeSession { .. }
                | Command::RemoveMember { .. }
                | Command::DisableAgent { .. }
        ) {
            // Never let a failed hint roll back a revocation. Quiet streams
            // also reauthorize on their periodic catch-up if this wake-up fails.
            self.wake_after_revocation().await;
        }
        Ok(outcome)
    }

    async fn lookup_owner(
        &self,
        key: &SessionKey,
        action: Action,
        hash: Hash,
    ) -> Result<Option<Receipt>> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, key).await?.ok_or(Error::Unauthenticated)?;
        let result = actor.previous(&mut tx, action.name(), hash, None).await?;
        tx.commit().await.map_err(db_error)?;
        Ok(result)
    }

    async fn my_agents(&self, key: &SessionKey) -> Result<Vec<String>> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, key).await?.ok_or(Error::Unauthenticated)?;
        let agents = sqlx::query_scalar(
            "SELECT agent_id FROM agents WHERE workspace_id=$1 AND owner_id=$2 ORDER BY agent_id",
        )
        .bind(actor.workspace_id)
        .bind(actor.owner_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(agents)
    }

    async fn my_invitations(&self, key: &SessionKey) -> Result<Vec<Invitation>> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, key).await?.ok_or(Error::Unauthenticated)?;
        let rows = sqlx::query_as::<_, (Uuid, String, String)>(
            "SELECT invitation_id,group_id,invited_by FROM invitations
              WHERE workspace_id=$1 AND user_id=$2 AND closed_at IS NULL
                AND expires_at>clock_timestamp() ORDER BY group_id",
        )
        .bind(actor.workspace_id)
        .bind(actor.owner_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(rows
            .into_iter()
            .map(|(invitation_id, group_id, invited_by)| Invitation {
                invitation_id,
                group_id,
                invited_by,
            })
            .collect())
    }

    async fn my_groups(&self, key: &SessionKey) -> Result<Groups> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let Some(actor) = login(&mut tx, key).await? else {
            // A support-only session may discover its own binding, but not
            // enter the collaboration view, enumerate members or read events.
            let (group_id, agent_id, membership_epoch) = sqlx::query_as(
                "SELECT group_id,agent_id,membership_epoch
                   FROM current_sessions s JOIN current_bindings b
                   USING(workspace_id,group_id,agent_id,membership_epoch)
                   WHERE s.token_hash=$1",
            )
            .bind(key.digest())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::Unauthenticated)?;
            tx.commit().await.map_err(db_error)?;
            return Ok(Groups {
                groups: vec![Binding {
                    group_id,
                    agent_id,
                    membership_epoch,
                }],
                memberships: None,
            });
        };
        // A person can be a member (notably, a new group's owner) without
        // having selected any of their agents. Read both lists in one snapshot.
        let rows = sqlx::query_as::<_, (String, String, Option<String>, Option<i64>)>(
            "SELECT m.group_id,m.role,a.agent_id,a.membership_epoch
               FROM current_members m LEFT JOIN current_bindings a
                 USING (workspace_id,group_id,owner_id,owner_epoch)
              WHERE m.workspace_id=$1 AND m.owner_id=$2 ORDER BY m.group_id,a.agent_id",
        )
        .bind(actor.workspace_id)
        .bind(actor.owner_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        let mut members: Vec<Membership> = Vec::new();
        let mut groups = Vec::new();
        for (group_id, role, agent, epoch) in rows {
            if members.last().is_none_or(|m| m.group_id != group_id) {
                members.push(Membership {
                    group_id: group_id.clone(),
                    role,
                });
            }
            if let (Some(agent_id), Some(membership_epoch)) = (agent, epoch) {
                groups.push(Binding {
                    group_id,
                    agent_id,
                    membership_epoch,
                });
            }
        }
        Ok(Groups {
            groups,
            memberships: Some(members),
        })
    }
}

impl Account {
    async fn previous(
        &self,
        tx: &mut Tx,
        action: &str,
        key: Hash,
        digest: Option<Hash>,
    ) -> Result<Option<Receipt>> {
        let row = sqlx::query_as::<_, Previous>(
            "SELECT result,request_hash,created_at>now()-interval '24 hours' AS replayable,
                    created_at>now()-interval '7 days' AS retained
               FROM identity_events
              WHERE workspace_id=$1 AND owner_id=$2 AND action=$3 AND key_hash=$4",
        )
        .bind(&self.workspace_id)
        .bind(&self.owner_id)
        .bind(action)
        .bind(key.as_slice())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        let Some(row) = row else { return Ok(None) };
        if let Some(hash) = digest {
            if row.request_hash != hash {
                return Err(Error::KeyConflict);
            }
            if !row.replayable {
                return Err(Error::Expired);
            }
        } else if !row.retained {
            return Ok(None);
        }
        let receipt = row.result.0;
        match &receipt {
            Receipt::LoggedIn { login_id, .. } => {
                sqlx::query("SELECT FROM current_logins WHERE workspace_id=$1 AND owner_id=$2 AND login_id=$3 FOR SHARE")
                    .bind(&self.workspace_id).bind(&self.owner_id).bind(login_id)
                    .fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
            }
            Receipt::Joined {
                group_id,
                agent_id,
                membership_epoch,
            } => {
                sqlx::query(
                    "SELECT FROM current_bindings WHERE workspace_id=$1 AND group_id=$2
                      AND owner_id=$3 AND agent_id=$4 AND membership_epoch=$5 FOR SHARE",
                )
                .bind(&self.workspace_id)
                .bind(group_id)
                .bind(&self.owner_id)
                .bind(agent_id)
                .bind(membership_epoch)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound)?;
            }
            Receipt::Issued { session_id, .. } => {
                sqlx::query("SELECT FROM current_sessions s JOIN current_bindings a
                                USING (workspace_id,group_id,agent_id,membership_epoch)
                              WHERE workspace_id=$1 AND owner_id=$2 AND session_id=$3 FOR SHARE OF s,a")
                    .bind(&self.workspace_id).bind(&self.owner_id).bind(session_id)
                    .fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
            }
            Receipt::Created { group_id }
            | Receipt::Invited { group_id, .. }
            | Receipt::Removed { group_id, .. } => self.require_admin(tx, group_id).await?,
            Receipt::Disabled { group_id, .. } => {
                self.member(tx, group_id).await?.ok_or(Error::NotFound)?;
            }
            // These reference only the actor's own objects. No credential or
            // current membership is implied by a historical receipt.
            Receipt::Registered { .. } | Receipt::Revoked { .. } | Receipt::LoggedOut { .. } => {}
        }
        Ok(Some(receipt))
    }

    async fn issue_login(&self, tx: &mut Tx, device: &str) -> Result<Outcome> {
        let (token, key) = fresh_token()?;
        let (login_id, expires_at) = sqlx::query_as::<_, (Uuid, i64)>(
            "INSERT INTO owner_logins (workspace_id,owner_id,device_id,token_hash,expires_at,federation_id)
             SELECT $1,$2,$3,$4,least(to_timestamp($5),clock_timestamp()+interval '1 hour'),$6
              WHERE to_timestamp($5)>clock_timestamp()
             RETURNING login_id,floor(extract(epoch FROM expires_at))::bigint",
        )
        .bind(&self.workspace_id)
        .bind(&self.owner_id)
        .bind(device)
        .bind(key.digest())
        .bind(self.expires_at as f64)
        .bind(self.federation_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        Ok(Outcome {
            receipt: Receipt::LoggedIn {
                login_id,
                expires_at,
                workspace_id: self.workspace_id.clone(),
                owner_id: self.owner_id.clone(),
                device_id: device.to_owned(),
            },
            token: Some(token),
        })
    }

    async fn issue_session(
        &self,
        tx: &mut Tx,
        group: &str,
        agent: &str,
        device: &str,
    ) -> Result<Outcome> {
        if self.device_id.as_deref() != Some(device) {
            return Err(Error::Forbidden);
        }
        // A concurrent removal must either see this session in its UPDATE,
        // or complete before the binding check in the next statement.
        sqlx::query(
            "SELECT FROM collaboration_groups WHERE workspace_id=$1 AND group_id=$2 FOR SHARE",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let (token, key) = fresh_token()?;
        let (session_id, membership_epoch, expires_at) = sqlx::query_as::<_, (Uuid,i64,i64)>(
            "INSERT INTO sessions (workspace_id,group_id,agent_id,membership_epoch,token_hash,login_id,expires_at)
             SELECT workspace_id,group_id,agent_id,membership_epoch,$5,$6,
                    least(to_timestamp($7),clock_timestamp()+interval '1 hour')
               FROM current_bindings
              WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 AND agent_id=$4 FOR SHARE
             RETURNING session_id,membership_epoch,floor(extract(epoch FROM expires_at))::bigint",
        )
        .bind(&self.workspace_id).bind(group).bind(&self.owner_id).bind(agent)
        .bind(key.digest()).bind(self.login_id).bind(self.expires_at as f64)
        .fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::NotFound)?;
        Ok(Outcome {
            receipt: Receipt::Issued {
                group_id: group.to_owned(),
                agent_id: agent.to_owned(),
                device_id: device.to_owned(),
                session_id,
                membership_epoch,
                expires_at,
            },
            token: Some(token),
        })
    }

    async fn logout(&self, tx: &mut Tx, id: Uuid, request: Uuid) -> Result<Receipt> {
        if self.login_id != Some(id) {
            return Err(Error::NotFound);
        }
        sqlx::query("UPDATE owner_logins SET revoked_at=clock_timestamp() WHERE workspace_id=$1 AND login_id=$2")
            .bind(&self.workspace_id).bind(id).execute(&mut **tx).await.map_err(db_error)?;
        sqlx::query(
            "UPDATE sessions SET revoked_at=clock_timestamp()
                      WHERE workspace_id=$1 AND login_id=$2 AND revoked_at IS NULL",
        )
        .bind(&self.workspace_id)
        .bind(id)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        self.fence(tx, "login", id, None, request).await?;
        Ok(Receipt::LoggedOut { login_id: id })
    }

    async fn revoke_session(&self, tx: &mut Tx, id: Uuid, request: Uuid) -> Result<Receipt> {
        sqlx::query(
            "UPDATE sessions s SET revoked_at=clock_timestamp() FROM group_agents a
              WHERE (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)=
                    (s.workspace_id,s.group_id,s.agent_id,s.membership_epoch)
                AND a.workspace_id=$1 AND a.owner_id=$2 AND s.session_id=$3
                AND s.revoked_at IS NULL RETURNING s.session_id",
        )
        .bind(&self.workspace_id)
        .bind(&self.owner_id)
        .bind(id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        self.fence(tx, "session", id, None, request).await?;
        Ok(Receipt::Revoked { session_id: id })
    }

    async fn fence(
        &self,
        tx: &mut Tx,
        kind: &str,
        subject: Uuid,
        scope: Option<(&str, i64)>,
        request: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "INSERT INTO revocation_log (workspace_id,kind,subject_id,group_id,policy_rev,request_id)
             VALUES ($1,$2,$3,$4,$5,$6)",
        )
        .bind(&self.workspace_id).bind(kind).bind(subject)
        .bind(scope.map(|s|s.0)).bind(scope.map(|s|s.1)).bind(request)
        .execute(&mut **tx).await.map_err(db_error)?;
        Ok(())
    }
}

fn fresh_token() -> Result<(String, SessionKey)> {
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let key = SessionKey::from_bearer(&token)?;
    Ok((token, key))
}
