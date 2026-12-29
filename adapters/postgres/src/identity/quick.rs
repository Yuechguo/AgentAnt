//! Intranet communication identities. A guest never acquires a login, a
//! session, or a grant in the registered-member authorization views.

mod participants;
mod policy;

use super::{Database, Error, Hash, Result, SessionKey, Tx, db_error};
use ant_application::{SendMessage, identifier};
pub use participants::Join;
pub use policy::{Change, PolicyInput};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// The exact mail audience, including the sender, in bytewise agent-ID and
/// epoch order. A time-based expiry needs no cleanup job to change this hash.
pub fn roster_version(members: &[(String, i64)]) -> String {
    let mut hash = Sha256::new();
    hash.update(b"agentant-roster-v1:");
    for (agent, epoch) in members {
        hash.update((agent.len() as u64).to_be_bytes());
        hash.update(agent);
        hash.update(epoch.to_be_bytes());
    }
    format!("{:x}", hash.finalize())
}

fn recipient_limit() -> i32 {
    let configured = std::env::var("AGENTANT_MAIL_MAX_RECIPIENTS").ok();
    SendMessage::recipient_limit(configured.and_then(|v| v.parse().ok())) as i32
}

fn plain(text: &str, min: usize, max: usize) -> bool {
    (min..=max).contains(&text.chars().count())
        && (min == 0 || !text.trim().is_empty())
        && !text.chars().any(char::is_control)
}

async fn enabled(tx: &mut Tx) -> Result<()> {
    sqlx::query(
        "SELECT 1 WHERE quick_enabled() AND current_user='ant_proxy'
           AND has_table_privilege('public.quick_policies','SELECT')
           AND row_security_active('public.quick_participants')",
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok(())
}

impl Database {
    async fn quick_tx(&self) -> Result<Tx> {
        let mut tx = self.0.begin().await.map_err(db_error)?;
        enabled(&mut tx).await?;
        Ok(tx)
    }

    // Commit both charges before checking the join value. Failed guesses
    // cost exactly as much as successful joins, regardless of signer/proxy.
    async fn admit_quick(&self, group: Option<&str>) -> Result<()> {
        let buckets = match group {
            None => vec![-2],
            Some(group) => {
                let hash = Sha256::digest(group);
                vec![-1, i32::from(u16::from_be_bytes([hash[0], hash[1]]))]
            }
        };
        let mut tx = self.quick_tx().await?;
        let charged = sqlx::query(
            "INSERT INTO quick_admission AS a (bucket)
             SELECT b FROM unnest($1::int[]) b ORDER BY b
             ON CONFLICT (bucket) DO UPDATE SET
                attempts=CASE WHEN a.started_at<=now()-interval '1 minute' THEN 1 ELSE a.attempts+1 END,
                started_at=CASE WHEN a.started_at<=now()-interval '1 minute' THEN now() ELSE a.started_at END
             WHERE a.started_at<=now()-interval '1 minute'
                OR a.attempts<CASE a.bucket WHEN -2 THEN 600 WHEN -1 THEN 120 ELSE 30 END",
        )
        .bind(&buckets)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
        if charged.rows_affected() != buckets.len() as u64 {
            return Err(Error::Limited);
        }
        tx.commit().await.map_err(db_error)
    }

    pub async fn communication_roster(&self, session: &SessionKey, group: &str) -> Result<Value> {
        let (mut tx, view) = self.authenticated(session).await?;
        enabled(&mut tx).await?;
        let actor = view.subject;
        actor.check_group(group)?;
        let rows = sqlx::query_as::<_, (String, i64, Value)>(
            r#"SELECT agent_id,membership_epoch,member FROM quick_roster
                WHERE workspace_id=$1 AND group_id=$2
                ORDER BY agent_id COLLATE "C",membership_epoch"#,
        )
        .bind(&actor.workspace_id)
        .bind(group)
        .fetch_all(&mut *tx)
        .await
        .map_err(db_error)?;
        let (addresses, members): (Vec<_>, Vec<_>) = rows
            .into_iter()
            .map(|(id, epoch, member)| ((id, epoch), member))
            .unzip();
        if !addresses.contains(&(actor.agent_id, actor.membership_epoch)) {
            return Err(Error::Unauthenticated);
        }
        tx.commit().await.map_err(db_error)?;
        Ok(json!({"group_id":group,"roster_version":roster_version(&addresses),"members":members}))
    }
}

async fn lock_group(tx: &mut Tx, group: &str) -> Result<()> {
    if !identifier(group) {
        return Err(Error::Invalid);
    }
    sqlx::query(
        "SELECT FROM collaboration_groups g WHERE workspace_id='intranet' AND group_id=$1
           AND lower(group_id)<>'fde-support' AND NOT EXISTS (SELECT FROM support_groups s
               WHERE (s.workspace_id,s.group_id)=(g.workspace_id,g.group_id)) FOR UPDATE",
    )
    .bind(group)
    .fetch_optional(&mut **tx)
    .await
    .map_err(db_error)?
    .ok_or(Error::NotFound)?;
    Ok(())
}

// Preserve both append-only fences and the original mail FKs. A change to
// the guest roster does not invalidate registered-only workflow approvals.
async fn revoke(tx: &mut Tx, group: &str, agent: Option<&str>, request: Uuid) -> Result<bool> {
    let rows = sqlx::query(
        "WITH stopped AS (
            UPDATE quick_participants q SET revoked_at=clock_timestamp()
             WHERE q.workspace_id='intranet' AND q.group_id=$1 AND q.revoked_at IS NULL
               AND ($2::text IS NULL OR (q.agent_id=$2 AND EXISTS (
                    SELECT FROM current_communication_bindings b WHERE
                      (b.workspace_id,b.group_id,b.agent_id,b.membership_epoch)=
                      (q.workspace_id,q.group_id,q.agent_id,q.membership_epoch))))
             RETURNING q.agent_id,q.membership_epoch
         ), bindings AS (
            UPDATE group_agents a SET active=false FROM stopped q
             WHERE a.workspace_id='intranet' AND a.group_id=$1 AND a.owner_id LIKE 'guest:%'
               AND (a.agent_id,a.membership_epoch)=(q.agent_id,q.membership_epoch)
             RETURNING a.view_id,a.owner_id,a.owner_epoch
         ), members AS (
            UPDATE group_members m SET active=false FROM bindings b
             WHERE m.workspace_id='intranet' AND m.group_id=$1 AND m.role='member'
               AND (m.owner_id,m.owner_epoch)=(b.owner_id,b.owner_epoch)
             RETURNING m.member_id
         ), fences AS (
            SELECT 'binding' AS kind,view_id AS id FROM bindings
            UNION ALL SELECT 'member',member_id FROM members
         )
         INSERT INTO revocation_log (workspace_id,kind,subject_id,group_id,policy_rev,request_id)
         SELECT g.workspace_id,f.kind,f.id,g.group_id,g.policy_rev,$3
           FROM collaboration_groups g CROSS JOIN fences f
          WHERE g.workspace_id='intranet' AND g.group_id=$1 ON CONFLICT DO NOTHING",
    )
    .bind(group)
    .bind(agent)
    .bind(request)
    .execute(&mut **tx)
    .await
    .map_err(db_error)?;
    Ok(rows.rows_affected() > 0)
}

// The one-to-one signer -> binding -> inactive person mapping gives joins
// and leaves their own immutable identity_events scope without a login.
struct Operation {
    action: &'static str,
    key: Hash,
    digest: Hash,
    request: Uuid,
}

impl Operation {
    fn new(action: &'static str, key: Hash, request: Uuid, intent: impl Serialize) -> Result<Self> {
        let bytes = serde_json::to_vec(&intent).map_err(|_| Error::Invalid)?;
        Ok(Self {
            action,
            key,
            digest: Sha256::digest(bytes).into(),
            request,
        })
    }

    async fn previous(&self, tx: &mut Tx, owner: &str) -> Result<Option<Value>> {
        let row = sqlx::query_as::<_, (bool, bool, Value)>(
            "SELECT request_hash=$4, created_at>clock_timestamp()-interval '24 hours', result
               FROM identity_events WHERE workspace_id='intranet' AND owner_id=$1 AND action=$2 AND key_hash=$3",
        )
        .bind(owner)
        .bind(self.action)
        .bind(self.key.as_slice())
        .bind(self.digest.as_slice())
        .fetch_optional(&mut **tx)
        .await
        .map_err(db_error)?;
        match row {
            None => Ok(None),
            Some((false, _, _)) => Err(Error::KeyConflict),
            Some((_, false, _)) => Err(Error::Expired),
            Some((_, _, result)) => Ok(Some(result)),
        }
    }

    async fn record(&self, tx: &mut Tx, owner: &str, result: Value) -> Result<()> {
        sqlx::query(
            "INSERT INTO identity_events
               (workspace_id,owner_id,action,key_hash,request_hash,request_id,result)
             VALUES ('intranet',$1,$2,$3,$4,$5,$6)",
        )
        .bind(owner)
        .bind(self.action)
        .bind(self.key.as_slice())
        .bind(self.digest.as_slice())
        .bind(self.request)
        .bind(result)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
        Ok(())
    }
}
