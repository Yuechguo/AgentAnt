mod mail;

use super::{Database, Principal, Tx, db_error};
use ant_application::{
    Change, CommandKey, Error, Hash, Operation, Receipt, Result, SendMessage, SessionKey, Store,
    Transaction,
};
use ant_tasks::{Item, State};
use async_trait::async_trait;
use sha2::{Digest, Sha256};
use sqlx::{FromRow, types::Json};
use uuid::Uuid;

// Lock order: group -> current session and grants -> command key -> business
// row -> recipient counters. Dropping this object rolls back the whole use case.
pub struct Write {
    tx: Tx,
    actor: Principal,
    key: CommandKey,
    // Recheck time-limited endpoints after any waits for receipt/inbox locks.
    temporary_views: Vec<Uuid>,
}

/// Native workflow mail is part of the surrounding authorized operation.
/// Reuse the same thread locks, pins, counters and outbox as normal sends;
/// the enclosing action receipt, not an independently committed HTTP request,
/// owns retries. No public key can contain this namespace separator.
pub(crate) async fn protocol_mail(
    tx: Tx,
    actor: &Principal,
    nonce: Uuid,
    mut message: SendMessage,
) -> Result<(Tx, Uuid)> {
    if !message.normalize() || message.target.direct_recipient().is_none() {
        return Err(Error::Invalid);
    }
    let key = CommandKey {
        operation: Operation::SendMessage {
            group_id: actor.group_id.clone(),
        },
        key_hash: Sha256::new()
            .chain_update(b"workflow\0")
            .chain_update(nonce.as_bytes())
            .finalize()
            .into(),
        roster_version: None,
        request_id: nonce,
    };
    let mut write = Write {
        tx,
        actor: actor.clone(),
        key,
        temporary_views: Vec::new(),
    };
    let change = write.deliver(&message).await?;
    if !write.temporary_views.is_empty() {
        return Err(Error::Forbidden);
    }
    let Receipt::Accepted { message_id, .. } = change.receipt else {
        return Err(Error::Unavailable);
    };
    if change.expected_events != 1 || write.mail_events(message_id).await? != 1 {
        return Err(Error::Unavailable);
    }
    Ok((write.tx, message_id))
}

#[async_trait]
impl Store for Database {
    type Transaction = Write;

    async fn begin(&self, session: &SessionKey, key: CommandKey) -> Result<Write> {
        if session.signer().is_some() && !matches!(key.operation, Operation::SendMessage { .. }) {
            return Err(Error::Forbidden);
        }
        let (mut tx, view) = self.authenticated(session).await?;
        let actor = view.subject;
        actor.check_group(key.group())?;
        if let Operation::ClaimItem { task_id, .. } = &key.operation {
            // Lookup and replay can finish before check_claim. Lock the
            // original participation grant before reading any receipt.
            sqlx::query(
                "SELECT FROM task_agents
                      WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3
                        AND membership_epoch=$4 AND task_id=$5 AND can_claim
                        AND mail_grant_id=task_grant_id FOR SHARE",
            )
            .bind(&actor.workspace_id)
            .bind(&actor.group_id)
            .bind(&actor.agent_id)
            .bind(actor.membership_epoch)
            .bind(task_id)
            .fetch_optional(&mut *tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        }
        Ok(Write {
            tx,
            actor,
            key,
            temporary_views: Vec::new(),
        })
    }
}

#[derive(FromRow)]
struct Stored {
    request_hash: Vec<u8>,
    result: Json<Receipt>,
    replayable: bool,
}

impl Write {
    async fn previous(&mut self, digest: Option<Hash>) -> Result<Option<Receipt>> {
        let a = &self.actor;
        let row = sqlx::query_as::<_, Stored>(
            "SELECT request_hash, result, retry_until > clock_timestamp() AS replayable
               FROM command_receipts
              WHERE workspace_id=$1 AND group_id=$2 AND agent_id=$3 AND membership_epoch=$4
                AND operation=$5 AND target=$6 AND key_hash=$7 AND expires_at > clock_timestamp()
              FOR SHARE",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(self.key.name())
        .bind(self.key.target())
        .bind(self.key.key_hash.as_slice())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(db_error)?;
        let Some(row) = row else { return Ok(None) };
        let result = row.result.0;
        if let Receipt::Accepted { message_id, .. } = &result {
            // Check the entire original audience, even before reporting a key
            // conflict. New joins must neither expand nor restore a receipt.
            self.authorize_replay(*message_id).await?;
        }
        if let Some(digest) = digest {
            if row.request_hash != digest {
                return Err(Error::KeyConflict);
            }
            if !row.replayable {
                return Err(Error::Expired);
            }
        }
        Ok(Some(result))
    }

    fn item_ids(&self) -> Result<(&str, &str)> {
        match &self.key.operation {
            Operation::ClaimItem {
                task_id, item_id, ..
            } => Ok((task_id, item_id)),
            _ => Err(Error::Invalid),
        }
    }
}

#[async_trait]
impl Transaction for Write {
    async fn lookup(&mut self) -> Result<Option<Receipt>> {
        self.previous(None).await
    }

    async fn reserve(&mut self, digest: Hash) -> Result<Option<Receipt>> {
        let a = &self.actor;
        let inserted = sqlx::query(
            "INSERT INTO command_receipts
              (workspace_id, group_id, agent_id, membership_epoch, operation, target,
               key_hash, request_hash, receipt_id)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9)
             ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch,operation,target,key_hash)
             DO NOTHING",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(self.key.name())
        .bind(self.key.target())
        .bind(self.key.key_hash.as_slice())
        .bind(digest.as_slice())
        .bind(self.key.request_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if inserted.rows_affected() == 1 {
            return Ok(None);
        }
        // A separate READ COMMITTED statement sees the concurrent winner.
        // A cleanup race must not be mistaken for a fresh reservation.
        self.previous(Some(digest))
            .await?
            .map(Some)
            .ok_or(Error::Expired)
    }

    async fn insert_message(&mut self, message: &SendMessage) -> Result<Change> {
        self.deliver(message).await
    }

    async fn lock_item(&mut self, plan_rev: &str) -> Result<Item> {
        let a = &self.actor;
        let (task_id, item_id) = self.item_ids()?;
        let (task_id, item_id) = (task_id.to_owned(), item_id.to_owned());
        crate::tasks::check_claim(&mut self.tx, a, &task_id, &item_id, plan_rev).await?;
        let (current, version, assignment_epoch, assigned, suspended) =
            sqlx::query_as::<_, (String, i64, i64, bool, bool)>(
                "SELECT plan_rev, item_version, assignment_epoch, assignee_id IS NOT NULL, suspended_at IS NOT NULL
               FROM items WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND item_id=$4
              FOR UPDATE",
            )
            .bind(&a.workspace_id)
            .bind(&a.group_id)
            .bind(task_id)
            .bind(item_id)
            .fetch_optional(&mut *self.tx)
            .await
            .map_err(db_error)?
            .ok_or(Error::NotFound)?;
        // check_claim has validated the per-topic agreement (or the exact
        // provisioned legacy revision) under the task lock.
        if current != plan_rev {
            return Err(Error::Stale);
        }
        Ok(Item {
            state: if suspended {
                State::Suspended
            } else if assigned {
                State::Claimed
            } else {
                State::Available
            },
            version,
            assignment_epoch,
        })
    }

    async fn assign(&mut self, claimed: Item) -> Result<Change> {
        let a = &self.actor;
        let (task_id, item_id) = self.item_ids()?;
        let item_id = item_id.to_owned();
        let changed = sqlx::query(
            "UPDATE items SET assignee_id=$5, assignee_epoch=$6, item_version=$7, assignment_epoch=$8
              WHERE workspace_id=$1 AND group_id=$2 AND task_id=$3 AND item_id=$4
                AND assignee_id IS NULL AND suspended_at IS NULL AND item_version=$7-1 AND assignment_epoch=$8-1"
        )
        .bind(&a.workspace_id).bind(&a.group_id).bind(task_id.to_owned()).bind(&item_id)
        .bind(&a.agent_id).bind(a.membership_epoch).bind(claimed.version).bind(claimed.assignment_epoch)
        .execute(&mut *self.tx).await.map_err(db_error)?;
        if changed.rows_affected() != 1 {
            return Err(Error::ClaimConflict);
        }
        Ok(Change {
            receipt: Receipt::Claimed {
                item_id,
                item_version: claimed.version,
                assignment_epoch: claimed.assignment_epoch,
            },
            expected_events: 1,
        })
    }

    async fn record_receipt_audit_and_event(&mut self, change: &Change) -> Result<()> {
        let a = &self.actor;
        let (object, version, epoch) = match &change.receipt {
            Receipt::Accepted { message_id, .. } => (message_id.to_string(), None, None),
            Receipt::Claimed {
                item_id,
                item_version,
                assignment_epoch,
            } => (
                item_id.clone(),
                Some(*item_version),
                Some(*assignment_epoch),
            ),
        };
        let filled = sqlx::query(
            "UPDATE command_receipts SET result=$1 WHERE receipt_id=$2 AND result IS NULL",
        )
        .bind(Json(&change.receipt))
        .bind(self.key.request_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if filled.rows_affected() != 1 {
            return Err(Error::Unavailable);
        }
        // Only the committing request links the receipt, audit and outbox.
        // A later replay has its own request ID and creates none of these rows.
        let audit = sqlx::query(
            "INSERT INTO audit_events (workspace_id,group_id,agent_id,membership_epoch,
                                       operation,target,request_id,object_id,item_version,assignment_epoch)
             VALUES ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(self.key.name())
        .bind(self.key.target())
        .bind(self.key.request_id)
        .bind(object)
        .bind(version)
        .bind(epoch)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        if audit.rows_affected() != 1 {
            return Err(Error::Unavailable);
        }
        let events = match &change.receipt {
            Receipt::Accepted { message_id, .. } => self.mail_events(*message_id).await?,
            Receipt::Claimed { .. } => self.claim_event().await?,
        };
        if events != change.expected_events {
            return Err(Error::Unavailable);
        }
        Ok(())
    }

    async fn commit(mut self) -> Result<()> {
        if !self.temporary_views.is_empty() {
            let live = sqlx::query_scalar::<_, Uuid>(
                "SELECT view_id FROM current_communication_bindings WHERE view_id=ANY($1)",
            )
            .bind(&self.temporary_views)
            .fetch_all(&mut *self.tx)
            .await
            .map_err(db_error)?;
            if self.temporary_views.contains(&self.actor.view_id)
                && !live.contains(&self.actor.view_id)
            {
                return Err(Error::Unauthenticated);
            }
            if live.len() != self.temporary_views.len() {
                return Err(if self.key.roster_version.is_some() {
                    Error::Stale
                } else {
                    Error::NotFound
                });
            }
        }
        self.tx.commit().await.map_err(db_error)
    }
}

impl Write {
    async fn claim_event(&mut self) -> Result<u64> {
        let a = &self.actor;
        let result = sqlx::query(
            "WITH head AS (
                INSERT INTO inbox_heads (workspace_id,group_id,agent_id,membership_epoch,last_position)
                VALUES ($1,$2,$3,$4,1)
                ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch)
                DO UPDATE SET last_position=inbox_heads.last_position+1 RETURNING last_position
             )
             INSERT INTO event_outbox (workspace_id,group_id,agent_id,membership_epoch,kind,position,request_id)
             SELECT $1,$2,$3,$4,'item.claimed',last_position,$5 FROM head",
        )
        .bind(&a.workspace_id)
        .bind(&a.group_id)
        .bind(&a.agent_id)
        .bind(a.membership_epoch)
        .bind(self.key.request_id)
        .execute(&mut *self.tx)
        .await
        .map_err(db_error)?;
        Ok(result.rows_affected())
    }
}
