use super::{Account, Error, Receipt, Result, Tx, db_error};
use uuid::Uuid;

// These mutations take an already authorized person, not a login. A team
// approval or one-use creation grant must never mint or impersonate a login.
pub(super) async fn create_group(
    tx: &mut Tx,
    workspace: &str,
    group: &str,
    owner: &str,
) -> Result<i64> {
    // A support desk is provisioned out of band together with its
    // ceiling and allowlist. It cannot be created as an ordinary mailbox.
    if group == "fde-support" {
        return Err(Error::Forbidden);
    }
    sqlx::query(
        "INSERT INTO collaboration_groups (workspace_id,group_id) VALUES ($1,$2)
         ON CONFLICT DO NOTHING RETURNING group_id",
    )
    .bind(workspace)
    .bind(group)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::IdentityConflict)?;
    sqlx::query_scalar(
        "INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch,role)
         VALUES ($1,$2,$3,1,'owner') RETURNING owner_epoch",
    )
    .bind(workspace)
    .bind(group)
    .bind(owner)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

pub(super) async fn add_member(
    tx: &mut Tx,
    workspace: &str,
    group: &str,
    owner: &str,
) -> Result<i64> {
    sqlx::query_scalar(
        "INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch)
         SELECT $1,$2,$3,coalesce(max(owner_epoch),0)+1 FROM group_members
          WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3
         ON CONFLICT DO NOTHING RETURNING owner_epoch",
    )
    .bind(workspace)
    .bind(group)
    .bind(owner)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::IdentityConflict)
}

pub(super) async fn bind(
    tx: &mut Tx,
    workspace: &str,
    group: &str,
    owner: &str,
    agent: &str,
    owner_epoch: i64,
) -> Result<i64> {
    let membership_epoch = sqlx::query_scalar(
        "INSERT INTO group_agents (workspace_id,group_id,agent_id,owner_id,owner_epoch,membership_epoch)
         SELECT $1,$2,$3,$4,$5,coalesce(max(membership_epoch),0)+1 FROM group_agents
          WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
         ON CONFLICT DO NOTHING RETURNING membership_epoch",
    )
    .bind(workspace).bind(group).bind(agent).bind(owner).bind(owner_epoch)
    .fetch_optional(&mut **tx).await.map_err(db_error)?.ok_or(Error::IdentityConflict)?;
    advance_policy(tx, workspace, group).await?;
    Ok(membership_epoch)
}

async fn advance_policy(tx: &mut Tx, workspace: &str, group: &str) -> Result<i64> {
    sqlx::query_scalar(
        "UPDATE collaboration_groups SET policy_rev=policy_rev+1
          WHERE workspace_id=$1 AND group_id=$2 RETURNING policy_rev",
    )
    .bind(workspace)
    .bind(group)
    .fetch_one(&mut **tx)
    .await
    .map_err(db_error)
}

impl Account {
    pub(super) async fn register(&self, tx: &mut Tx, agent: &str) -> Result<Receipt> {
        sqlx::query(
            "INSERT INTO agents (workspace_id,agent_id,owner_id) VALUES ($1,$2,$3)
             ON CONFLICT DO NOTHING RETURNING agent_id",
        )
        .bind(&self.workspace_id)
        .bind(agent)
        .bind(&self.owner_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::IdentityConflict)?;
        Ok(Receipt::Registered {
            agent_id: agent.to_owned(),
        })
    }

    pub(super) async fn create(&self, tx: &mut Tx, group: &str) -> Result<Receipt> {
        // The owner is a person. Even the first agent requires a separate join.
        create_group(tx, &self.workspace_id, group, &self.owner_id).await?;
        Ok(Receipt::Created {
            group_id: group.to_owned(),
        })
    }

    /// Serialize membership changes in one group. The unique active indexes
    /// protect the invariant as well, including during a concurrent rejoin.
    pub(super) async fn lock_group(&self, tx: &mut Tx, group: &str) -> Result<()> {
        sqlx::query(
            "SELECT FROM collaboration_groups WHERE workspace_id=$1 AND group_id=$2 FOR UPDATE",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        Ok(())
    }

    pub(super) async fn require_agent(&self, tx: &mut Tx, agent: &str) -> Result<()> {
        sqlx::query("SELECT FROM agents WHERE workspace_id=$1 AND owner_id=$2 AND agent_id=$3")
            .bind(&self.workspace_id)
            .bind(&self.owner_id)
            .bind(agent)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        Ok(())
    }

    pub(super) async fn member(&self, tx: &mut Tx, group: &str) -> Result<Option<(i64, bool)>> {
        sqlx::query_as(
            "SELECT owner_epoch,role='owner' FROM current_members
              WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 FOR SHARE",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(&self.owner_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)
    }

    pub(super) async fn require_admin(&self, tx: &mut Tx, group: &str) -> Result<()> {
        let (_, owner) = self.member(tx, group).await?.ok_or(Error::NotFound)?;
        if !owner {
            return Err(Error::Forbidden);
        }
        Ok(())
    }

    pub(super) async fn invite(&self, tx: &mut Tx, group: &str, user: &str) -> Result<Receipt> {
        self.lock_group(tx, group).await?;
        self.require_admin(tx, group).await?;
        if user == self.owner_id {
            return Err(Error::Invalid);
        }
        sqlx::query("SELECT FROM people WHERE workspace_id=$1 AND owner_id=$2 AND active")
            .bind(&self.workspace_id)
            .bind(user)
            .fetch_optional(&mut **tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        sqlx::query(
            "UPDATE invitations SET closed_at=clock_timestamp()
              WHERE workspace_id=$1 AND group_id=$2 AND user_id=$3
                AND closed_at IS NULL AND expires_at<=clock_timestamp()",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(user)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        let invitation_id = sqlx::query_scalar(
            "INSERT INTO invitations (workspace_id,group_id,user_id,invited_by)
             SELECT $1,$2,$3,$4 WHERE NOT EXISTS (
                SELECT FROM current_members WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3)
             ON CONFLICT DO NOTHING RETURNING invitation_id",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(user)
        .bind(&self.owner_id)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::IdentityConflict)?;
        Ok(Receipt::Invited {
            group_id: group.to_owned(),
            user_id: user.to_owned(),
            invitation_id,
        })
    }

    pub(super) async fn join(
        &self,
        tx: &mut Tx,
        group: &str,
        agent: &str,
        invitation: Option<Uuid>,
    ) -> Result<Receipt> {
        self.lock_group(tx, group).await?;
        self.require_agent(tx, agent).await?;
        let owner_epoch = match self.member(tx, group).await? {
            Some((epoch, _)) if invitation.is_none() => {
                // A member may rebind an agent they detached themselves, but
                // cannot undo an administrator's stop in the same membership.
                let blocked: bool = sqlx::query_scalar(
                    "SELECT EXISTS (
                        SELECT FROM group_agents a
                        JOIN revocation_log r ON r.workspace_id=a.workspace_id
                          AND r.kind='binding' AND r.subject_id=a.view_id
                        LEFT JOIN identity_events e ON e.workspace_id=r.workspace_id
                          AND e.request_id=r.request_id
                        WHERE a.workspace_id=$1 AND a.group_id=$2 AND a.agent_id=$3
                          AND a.owner_epoch=$4 AND e.owner_id IS DISTINCT FROM $5)",
                )
                .bind(&self.workspace_id)
                .bind(group)
                .bind(agent)
                .bind(epoch)
                .bind(&self.owner_id)
                .fetch_one(&mut **tx)
                .await
                .map_err(db_error)?;
                if blocked {
                    return Err(Error::Forbidden);
                }
                epoch
            }
            Some(_) => return Err(Error::IdentityConflict),
            None => {
                let intranet: bool = sqlx::query_scalar(
                    "UPDATE invitations SET closed_at=clock_timestamp()
                      WHERE workspace_id=$1 AND group_id=$2 AND user_id=$3 AND invitation_id=$4
                        AND closed_at IS NULL AND expires_at>clock_timestamp()
                     RETURNING coalesce(current_setting('agentant.intranet',true)='on',false)",
                )
                .bind(&self.workspace_id)
                .bind(group)
                .bind(&self.owner_id)
                .bind(invitation.ok_or(Error::NotFound)?)
                .fetch_optional(&mut **tx)
                .await
                .map_err(db_error)?
                .ok_or(Error::NotFound)?;
                if intranet {
                    // An invitation won the race with review. Never let the
                    // superseded request admit this person again after removal.
                    sqlx::query(
                        "UPDATE team_join_requests SET state='denied'
                          WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 AND state='pending'",
                    )
                    .bind(&self.workspace_id)
                    .bind(group)
                    .bind(&self.owner_id)
                    .execute(&mut **tx)
                    .await
                    .map_err(db_error)?;
                }
                add_member(tx, &self.workspace_id, group, &self.owner_id).await?
            }
        };
        let membership_epoch = bind(
            tx,
            &self.workspace_id,
            group,
            &self.owner_id,
            agent,
            owner_epoch,
        )
        .await?;
        Ok(Receipt::Joined {
            group_id: group.to_owned(),
            agent_id: agent.to_owned(),
            membership_epoch,
        })
    }

    pub(super) async fn remove(
        &self,
        tx: &mut Tx,
        group: &str,
        user: &str,
        request: Uuid,
    ) -> Result<Receipt> {
        self.lock_group(tx, group).await?;
        self.require_admin(tx, group).await?;
        if user == self.owner_id {
            return Err(Error::Forbidden);
        }
        self.revoke_member(tx, group, user, request).await?;
        Ok(Receipt::Removed {
            group_id: group.to_owned(),
            user_id: user.to_owned(),
        })
    }

    /// Both administrative removal and voluntary departure must hold the
    /// group lock and fence all bindings at the same policy revision.
    pub(super) async fn revoke_member(
        &self,
        tx: &mut Tx,
        group: &str,
        user: &str,
        request: Uuid,
    ) -> Result<()> {
        let member = sqlx::query_scalar(
            "UPDATE group_members SET active=false WHERE workspace_id=$1 AND group_id=$2
                AND owner_id=$3 AND active AND role='member' RETURNING member_id",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(user)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let rev = advance_policy(tx, &self.workspace_id, group).await?;
        self.fence(tx, "member", member, Some((group, rev)), request)
            .await?;
        self.unbind(tx, group, user, None, rev, request).await
    }

    pub(super) async fn disable(
        &self,
        tx: &mut Tx,
        group: &str,
        agent: &str,
        request: Uuid,
    ) -> Result<Receipt> {
        self.lock_group(tx, group).await?;
        let (_, admin) = self.member(tx, group).await?.ok_or(Error::NotFound)?;
        let user = sqlx::query_scalar::<_, String>(
            "SELECT owner_id FROM current_bindings WHERE workspace_id=$1 AND group_id=$2
                AND agent_id=$3 AND (owner_id=$4 OR $5)",
        )
        .bind(&self.workspace_id)
        .bind(group)
        .bind(agent)
        .bind(&self.owner_id)
        .bind(admin)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::NotFound)?;
        let rev = advance_policy(tx, &self.workspace_id, group).await?;
        self.unbind(tx, group, &user, Some(agent), rev, request)
            .await?;
        Ok(Receipt::Disabled {
            group_id: group.to_owned(),
            agent_id: agent.to_owned(),
        })
    }

    /// Preserve history and assignees for independent review. Removing a
    /// binding fences execution; it must not turn a claim into available work.
    async fn unbind(
        &self,
        tx: &mut Tx,
        group: &str,
        user: &str,
        agent: Option<&str>,
        policy_rev: i64,
        request: Uuid,
    ) -> Result<()> {
        sqlx::query(
            "WITH revoked AS (
                UPDATE group_agents SET active=false
                 WHERE workspace_id=$1 AND group_id=$2 AND owner_id=$3 AND active
                   AND ($4::text IS NULL OR agent_id=$4)
                 RETURNING agent_id,membership_epoch,view_id
             ), close_sessions AS (
                UPDATE sessions s SET revoked_at=clock_timestamp() FROM revoked r
                 WHERE s.workspace_id=$1 AND s.group_id=$2 AND s.agent_id=r.agent_id
                   AND s.membership_epoch=r.membership_epoch AND s.revoked_at IS NULL
             ), hold_work AS (
                UPDATE items i SET suspended_at=clock_timestamp(), item_version=item_version+1,
                                   assignment_epoch=assignment_epoch+1 FROM revoked r
                 WHERE i.workspace_id=$1 AND i.group_id=$2 AND i.assignee_id=r.agent_id
                   AND i.assignee_epoch=r.membership_epoch AND i.suspended_at IS NULL
             )
             INSERT INTO revocation_log (workspace_id,kind,subject_id,group_id,policy_rev,request_id)
             SELECT $1,'binding',r.view_id,$2,$5,$6 FROM revoked r",
        )
        .bind(&self.workspace_id).bind(group).bind(user).bind(agent).bind(policy_rev).bind(request)
        .execute(&mut **tx).await.map_err(db_error)?;
        Ok(())
    }
}
