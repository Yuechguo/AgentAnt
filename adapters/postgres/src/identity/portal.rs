//! Intranet controls. Only the final, one-use creation command accepts an
//! agent session; all other operations require a current human login.

use super::{
    Account, Database, Error, Hash, Result, SessionKey, Tx, db_error, lock_account, login,
    membership,
};
use crate::flow::Scope;
use ant_application::identifier;
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

// Only validated identifiers and decisions enter the immutable control log.
// In particular the request ID here is an application ID, not the HTTP trace.
#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "snake_case")]
enum Change<'a> {
    Apply {
        group_id: &'a str,
        agent_id: &'a str,
    },
    Review {
        group_id: &'a str,
        request_id: Uuid,
        approve: bool,
    },
    Leave {
        group_id: &'a str,
    },
    Grant {
        agent_id: &'a str,
        group_id: &'a str,
        ttl_seconds: i32,
    },
    Revoke {
        grant_id: Uuid,
    },
}

impl Change<'_> {
    fn action(self) -> &'static str {
        match self {
            Self::Apply { .. } => "team_apply",
            Self::Review { .. } => "team_review",
            Self::Leave { .. } => "team_leave",
            Self::Grant { .. } => "issue_group_grant",
            Self::Revoke { .. } => "revoke_group_grant",
        }
    }
}

fn creation_target(group: &str) -> Result<()> {
    if !identifier(group) {
        return Err(Error::Invalid);
    }
    if matches!(
        group.to_ascii_lowercase().as_str(),
        "admin" | "admins" | "fde-support"
    ) {
        return Err(Error::Forbidden);
    }
    Ok(())
}

impl Database {
    pub async fn team(&self, auth: &SessionKey, group: &str) -> Result<Value> {
        if !identifier(group) {
            return Err(Error::Invalid);
        }
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, auth).await?.ok_or(Error::Unauthenticated)?;
        actor.require_admin(&mut tx, group).await?;
        // One snapshot: approval moves a person from requests to members.
        // A group owner need not have bound any agent.
        let team = sqlx::query_scalar(
            "SELECT jsonb_build_object(
               'members', ARRAY(
                  SELECT jsonb_build_object('owner_id',m.owner_id,'role',m.role,'agents',ARRAY(
                     SELECT b.agent_id FROM current_bindings b
                      WHERE (b.workspace_id,b.group_id,b.owner_id,b.owner_epoch)=
                            (m.workspace_id,m.group_id,m.owner_id,m.owner_epoch)
                      ORDER BY b.agent_id))
                  FROM current_members m WHERE workspace_id=$1 AND group_id=$2 ORDER BY owner_id),
               'requests', ARRAY(
                  SELECT jsonb_build_object('request_id',request_id,'owner_id',owner_id,'agent_id',agent_id)
                  FROM team_join_requests WHERE workspace_id=$1 AND group_id=$2 AND state='pending'
                  ORDER BY created_at,request_id))
             WHERE NOT EXISTS (SELECT FROM support_groups WHERE workspace_id=$1 AND group_id=$2)",
        )
        .bind(&actor.workspace_id)
        .bind(group)
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        tx.commit().await.map_err(db_error)?;
        Ok(team)
    }

    pub async fn group_grants(&self, auth: &SessionKey) -> Result<Value> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        let actor = login(&mut tx, auth).await?.ok_or(Error::Unauthenticated)?;
        let grants: Vec<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('grant_id',grant_id,'agent_id',agent_id,
                         'group_id',group_id,'expires_at',floor(extract(epoch FROM expires_at))::bigint)
               FROM group_creation_grants g
              WHERE workspace_id=$1 AND owner_id=$2 AND expires_at>clock_timestamp()
                AND NOT EXISTS (SELECT FROM group_grant_closures c WHERE c.grant_id=g.grant_id)
              ORDER BY expires_at DESC,grant_id",
        )
        .bind(&actor.workspace_id)
        .bind(&actor.owner_id)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        Ok(json!({"grants":grants}))
    }

    pub async fn apply_to_team(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        group_id: &str,
        agent_id: &str,
    ) -> Result<Value> {
        self.team_change(auth, key, id, Change::Apply { group_id, agent_id })
            .await
    }

    pub async fn review_team(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        group_id: &str,
        request_id: Uuid,
        approve: bool,
    ) -> Result<Value> {
        self.team_change(
            auth,
            key,
            id,
            Change::Review {
                group_id,
                request_id,
                approve,
            },
        )
        .await
    }

    pub async fn leave_team(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        group_id: &str,
    ) -> Result<Value> {
        self.team_change(auth, key, id, Change::Leave { group_id })
            .await
    }

    pub async fn grant_group_creation(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        agent_id: &str,
        group_id: &str,
        ttl_seconds: i32,
    ) -> Result<Value> {
        self.team_change(
            auth,
            key,
            id,
            Change::Grant {
                agent_id,
                group_id,
                ttl_seconds,
            },
        )
        .await
    }

    pub async fn revoke_group_grant(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        grant_id: Uuid,
    ) -> Result<Value> {
        self.team_change(auth, key, id, Change::Revoke { grant_id })
            .await
    }

    async fn team_change(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        change: Change<'_>,
    ) -> Result<Value> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        // The same person lock as the original Owner API serializes devices
        // and proxies, including logout, before any receipt lookup.
        let actor = lock_account(&mut tx, auth, false).await?;
        if let Change::Review { group_id, .. } = change {
            actor.lock_team(&mut tx, group_id).await?;
            actor.require_admin(&mut tx, group_id).await?;
        }
        let digest = Sha256::digest(serde_json::to_vec(&change).map_err(|_| Error::Invalid)?);
        let previous = sqlx::query_as::<_, (bool, bool, Value)>(
            "SELECT request_hash=$5,created_at>clock_timestamp()-interval '24 hours',result->'reply'
               FROM identity_events
              WHERE workspace_id=$1 AND owner_id=$2 AND action=$3 AND key_hash=$4",
        )
        .bind(&actor.workspace_id)
        .bind(&actor.owner_id)
        .bind(change.action())
        .bind(key.as_slice())
        .bind(&digest[..])
        .fetch_optional(&mut *tx)
        .await
        .map_err(db_error)?;
        if let Some((same, fresh, reply)) = previous {
            if !same {
                return Err(Error::KeyConflict);
            }
            if !fresh {
                return Err(Error::Expired);
            }
            tx.commit().await.map_err(db_error)?;
            return Ok(reply);
        }
        let reply = match change {
            Change::Apply { group_id, agent_id } => {
                let request_id = actor.request_join(&mut tx, group_id, agent_id).await?;
                json!({"request_id":request_id,"status":"pending"})
            }
            Change::Review {
                group_id,
                request_id,
                approve,
            } => actor.decide(&mut tx, group_id, request_id, approve).await?,
            Change::Leave { group_id } => {
                actor.lock_team(&mut tx, group_id).await?;
                let (_, admin) = actor
                    .member(&mut tx, group_id)
                    .await?
                    .ok_or(Error::NotFound)?;
                if admin {
                    return Err(Error::Forbidden);
                }
                actor
                    .revoke_member(&mut tx, group_id, &actor.owner_id, id)
                    .await?;
                json!({"status":"left"})
            }
            Change::Grant {
                agent_id,
                group_id,
                ttl_seconds,
            } => {
                actor
                    .grant_creation(&mut tx, agent_id, group_id, ttl_seconds)
                    .await?
            }
            Change::Revoke { grant_id } => {
                sqlx::query(
                    "INSERT INTO group_grant_closures (grant_id,outcome,request_id)
                     SELECT grant_id,'revoked',$4 FROM group_creation_grants
                      WHERE workspace_id=$1 AND owner_id=$2 AND grant_id=$3
                        AND expires_at>clock_timestamp()
                     ON CONFLICT (grant_id) DO NOTHING RETURNING grant_id",
                )
                .bind(&actor.workspace_id)
                .bind(&actor.owner_id)
                .bind(grant_id)
                .bind(id)
                .fetch_optional(&mut *tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound)?;
                json!({"status":"revoked"})
            }
        };
        sqlx::query(
            "INSERT INTO identity_events
               (workspace_id,owner_id,action,key_hash,request_hash,request_id,result)
             VALUES ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(&actor.workspace_id)
        .bind(&actor.owner_id)
        .bind(change.action())
        .bind(key.as_slice())
        .bind(&digest[..])
        .bind(id)
        .bind(json!({"target":change,"reply":reply}))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        tx.commit().await.map_err(db_error)?;
        if matches!(change, Change::Leave { .. }) {
            self.wake_after_revocation().await;
        }
        Ok(reply)
    }
}

impl Account {
    async fn lock_team(&self, tx: &mut Tx, group: &str) -> Result<()> {
        if !identifier(group) {
            return Err(Error::Invalid);
        }
        self.lock_group(tx, group).await?;
        if sqlx::query("SELECT FROM support_groups WHERE workspace_id=$1 AND group_id=$2")
            .bind(&self.workspace_id)
            .bind(group)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?
            .is_some()
        {
            return Err(Error::NotFound);
        }
        Ok(())
    }

    /// Shared with device enrollment. The caller already locked the person;
    /// never retarget an application a reviewer or another device has seen.
    pub(super) async fn request_join(&self, tx: &mut Tx, group: &str, agent: &str) -> Result<Uuid> {
        if !identifier(agent) {
            return Err(Error::Invalid);
        }
        self.require_agent(tx, agent).await?;
        self.lock_team(tx, group).await?;
        if self.member(tx, group).await?.is_some() {
            return Err(Error::IdentityConflict);
        }
        if let Some((id, pending)) = sqlx::query_as::<_, (Uuid, String)>(
            "SELECT request_id,agent_id FROM team_join_requests
              WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 AND state='pending'",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(&self.owner_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        {
            return (pending == agent)
                .then_some(id)
                .ok_or(Error::IdentityConflict);
        }
        sqlx::query_scalar(
            "INSERT INTO team_join_requests (workspace_id,group_id,owner_id,agent_id)
             VALUES ($1,$2,$3,$4) ON CONFLICT DO NOTHING RETURNING request_id",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(&self.owner_id)
        .bind(agent)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::IdentityConflict)
    }

    // The group lock and current administrator check precede even replay.
    async fn decide(
        &self,
        tx: &mut Tx,
        group: &str,
        request: Uuid,
        approve: bool,
    ) -> Result<Value> {
        let (owner, agent) = sqlx::query_as::<_, (String, String)>(
            "SELECT r.owner_id,r.agent_id FROM team_join_requests r
               JOIN people p USING (workspace_id,owner_id)
              WHERE r.workspace_id=$1 AND r.group_id=$2 AND r.request_id=$3 AND r.state='pending'
                AND (NOT $4 OR p.active) FOR UPDATE OF r",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(request)
        .bind(approve)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let epoch = if approve {
            // An older parallel invitation must not survive a subsequent exit.
            sqlx::query(
                "UPDATE invitations SET closed_at=clock_timestamp()
                  WHERE workspace_id=$1 AND group_id=$2 AND user_id=$3 AND closed_at IS NULL",
            )
            .bind(&self.workspace_id)
            .bind(group)
            .bind(&owner)
            .execute(&mut **tx)
            .await
            .map_err(db_error)?;
            let member = membership::add_member(tx, &self.workspace_id, group, &owner).await?;
            Some(membership::bind(tx, &self.workspace_id, group, &owner, &agent, member).await?)
        } else {
            None
        };
        let state = if approve { "joined" } else { "denied" };
        sqlx::query(
            "UPDATE team_join_requests SET state=$4,membership_epoch=$5
              WHERE workspace_id=$1 AND group_id=$2 AND request_id=$3 AND state='pending'
              RETURNING request_id",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(request)
        .bind(state)
        .bind(epoch)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        Ok(json!({"status":state}))
    }

    async fn grant_creation(
        &self,
        tx: &mut Tx,
        agent: &str,
        group: &str,
        ttl: i32,
    ) -> Result<Value> {
        creation_target(group)?;
        if !identifier(agent) || !(60..=86_400).contains(&ttl) {
            return Err(Error::Invalid);
        }
        self.require_agent(tx, agent).await?;
        let (grant_id, expires_at) = sqlx::query_as::<_, (Uuid, i64)>(
            "INSERT INTO group_creation_grants (workspace_id,owner_id,agent_id,group_id,expires_at)
             VALUES ($1,$2,$3,$4,statement_timestamp()+$5::int*interval '1 second')
             RETURNING grant_id,floor(extract(epoch FROM expires_at))::bigint",
        )
        .bind(&self.workspace_id)
        .bind(&self.owner_id)
        .bind(agent)
        .bind(group)
        .bind(ttl)
        .fetch_one(&mut **tx)
        .await
        .map_err(db_error)?;
        Ok(json!({"grant_id":grant_id,"agent_id":agent,"group_id":group,"expires_at":expires_at}))
    }
}

impl Database {
    /// Open an ordinary agent session here, so a workload or support flow
    /// cannot be passed in place of it. Replay is scoped to the binding, but
    /// the grant is single-use across all of this agent's bindings.
    pub async fn create_with_grant(
        &self,
        auth: &SessionKey,
        key: Hash,
        id: Uuid,
        grant: Uuid,
        group: &str,
    ) -> Result<Value> {
        let mut flow = self.flow(auth, None, Some(key), id, Scope::Current).await?;
        creation_target(group)?;
        if let Some(old) = flow
            .reserve("redeem_group_grant", "me/group-creations", &(grant, group))
            .await?
        {
            return flow.finish(old).await;
        }
        let a = &flow.actor;
        sqlx::query(
            "INSERT INTO group_grant_closures (grant_id,outcome,request_id)
             SELECT grant_id,'consumed',$6 FROM group_creation_grants
              WHERE workspace_id=$1 AND owner_id=$2 AND agent_id=$3 AND group_id=$4
                AND grant_id=$5 AND expires_at>clock_timestamp()
             ON CONFLICT (grant_id) DO NOTHING RETURNING grant_id",
        )
        .bind(&a.workspace_id)
        .bind(&a.owner_id)
        .bind(&a.agent_id)
        .bind(group)
        .bind(grant)
        .bind(id)
        .fetch_optional(&mut *flow.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let epoch =
            membership::create_group(&mut flow.tx, &a.workspace_id, group, &a.owner_id).await?;
        membership::bind(
            &mut flow.tx,
            &a.workspace_id,
            group,
            &a.owner_id,
            &a.agent_id,
            epoch,
        )
        .await?;
        // A competing closure or group insert may have waited and rolled
        // back. Check wall time again before committing the new binding.
        sqlx::query(
            "SELECT FROM group_creation_grants WHERE grant_id=$1 AND expires_at>clock_timestamp()",
        )
        .bind(grant)
        .fetch_optional(&mut *flow.tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let reply = json!({"status":"created","group_id":group,"agent_id":a.agent_id});
        flow.finish(reply).await
    }
}
