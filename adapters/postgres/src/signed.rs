//! Signing keys never create `sessions` or `owner_logins` rows. Like legacy
//! sessions they must pass the group fence and a live check on every read.

use super::{Database, Principal, Tx, VerifiedView, db_error};
use ant_application::{Error, Hash, Result};
use uuid::Uuid;

impl Database {
    /// A separately committed reservation is shared across gateways, even if
    /// the business transaction rolls back. Unknown signers can only enroll.
    pub async fn consume_nonce(
        &self,
        fingerprint: &Hash,
        nonce: Uuid,
        expires: i64,
        enrolling: bool,
        leave_retry: Option<&Hash>,
    ) -> Result<()> {
        sqlx::query(
            "WITH cleanup AS (
                DELETE FROM signed_request_nonces WHERE (fingerprint,nonce) IN (
                    SELECT fingerprint,nonce FROM signed_request_nonces
                    WHERE expires_at <= statement_timestamp() ORDER BY expires_at LIMIT 16
                )
             )
             INSERT INTO signed_request_nonces(fingerprint,nonce,expires_at)
             SELECT $1,$2,to_timestamp($3) WHERE to_timestamp($3)>clock_timestamp()
               AND to_timestamp($3)<=clock_timestamp()+interval '65 seconds'
               AND ($4 OR EXISTS (
                   SELECT FROM quick_participants p
                    WHERE p.fingerprint=$1 AND p.expires_at>clock_timestamp()
                      AND (p.revoked_at IS NULL OR ($5::bytea IS NOT NULL AND EXISTS (
                           SELECT FROM group_agents a JOIN identity_events e USING (workspace_id,owner_id)
                            WHERE (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)=
                                  (p.workspace_id,p.group_id,p.agent_id,p.membership_epoch)
                              AND e.action='quick_leave' AND e.key_hash=$5
                       )))))
             ON CONFLICT DO NOTHING RETURNING nonce",
        )
        .bind(fingerprint.as_slice())
        .bind(nonce)
        .bind(expires as f64)
        .bind(enrolling)
        .bind(leave_retry.map(|key| key.as_slice()))
        .fetch_optional(&self.0)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
        Ok(())
    }
}

pub(super) async fn lock_binding(tx: &mut Tx, signer: &Hash) -> Result<VerifiedView> {
    let policy_rev = sqlx::query_scalar(
        "SELECT g.policy_rev FROM quick_participants p JOIN collaboration_groups g
             USING(workspace_id,group_id) WHERE p.fingerprint=$1 FOR SHARE OF g",
    )
    .bind(signer.as_slice())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Unauthenticated)?;

    // Read at a fresh snapshot after waiting for a concurrent removal/rotation.
    let (workspace_id, group_id, agent_id, membership_epoch, view_id, owner_id) = sqlx::query_as(
        "SELECT b.workspace_id,b.group_id,b.agent_id,b.membership_epoch,b.view_id,b.owner_id
           FROM quick_participants p JOIN current_communication_bindings b
                USING(workspace_id,group_id,agent_id,membership_epoch)
          WHERE p.fingerprint=$1 AND p.revoked_at IS NULL AND p.expires_at>clock_timestamp()
            AND NOT EXISTS (SELECT FROM support_groups s WHERE
                (s.workspace_id,s.group_id)=(b.workspace_id,b.group_id))
          FOR SHARE OF b",
    )
    .bind(signer.as_slice())
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::Unauthenticated)?;
    Ok(VerifiedView {
        policy_rev,
        subject: Principal {
            workspace_id,
            group_id,
            agent_id,
            membership_epoch,
            view_id,
            owner_id,
        },
    })
}

/// The group lock fences mutations but cannot stop time passing during a read.
pub(super) async fn still_live(tx: &mut Tx, view: Uuid) -> Result<()> {
    sqlx::query("SELECT FROM current_communication_bindings WHERE view_id=$1")
        .bind(view)
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?
        .ok_or(Error::Unauthenticated)?;
    Ok(())
}
