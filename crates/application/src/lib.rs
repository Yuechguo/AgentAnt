//! The application owns transaction boundaries. A store may not commit individual writes.

pub mod access;
pub mod identity;
pub mod reads;
pub mod workflows;

pub use ant_mail::{
    AssetRef, ContextRef, DeliveryState, Kind, MAX_RECIPIENTS, Parent, SendMessage, Target,
};
use ant_tasks::{Action, Item, Rejection};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub type Result<T> = std::result::Result<T, Error>;
pub type Hash = [u8; 32];

#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum Error {
    #[error("invalid_request")]
    Invalid,
    #[error("unauthenticated")]
    Unauthenticated,
    #[error("not_found")]
    NotFound,
    #[error("forbidden")]
    Forbidden,
    #[error("idempotency_conflict")]
    KeyConflict,
    #[error("identity_conflict")]
    IdentityConflict,
    #[error("conflict")]
    Conflict,
    #[error("limited")]
    Limited,
    #[error("claim_conflict")]
    ClaimConflict,
    #[error("precondition_failed")]
    Stale,
    #[error("resync_required")]
    BadCursor,
    #[error("retry_window_expired")]
    Expired,
    #[error("unavailable")]
    Unavailable,
}

/// Keep raw credentials out of storage, traces and background streams.
#[derive(Clone)]
pub struct SessionKey(Identity);

#[derive(Clone)]
enum Identity {
    Bearer(Hash),
    Signed(Hash),
}

impl SessionKey {
    pub fn from_bearer(token: &str) -> Result<Self> {
        if !(32..=256).contains(&token.len()) || !token.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(Error::Unauthenticated);
        }
        Ok(Self(Identity::Bearer(Sha256::digest(token).into())))
    }

    /// Only after signature verification and shared nonce admission. A public
    /// fingerprint must never be usable as a bearer digest, even accidentally.
    pub fn from_verified_signer(fingerprint: Hash) -> Self {
        Self(Identity::Signed(fingerprint))
    }

    pub fn digest(&self) -> Option<&[u8]> {
        match &self.0 {
            Identity::Bearer(digest) => Some(digest),
            Identity::Signed(_) => None,
        }
    }

    pub fn signer(&self) -> Option<&Hash> {
        match &self.0 {
            Identity::Bearer(_) => None,
            Identity::Signed(key) => Some(key),
        }
    }
}

fn valid_key(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

/// A v1 identifier can also be used as a single canonical target segment.
pub fn identifier(s: &str) -> bool {
    valid_key(s) && !matches!(s, "." | "..")
}

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum Operation {
    SendMessage {
        group_id: String,
    },
    ClaimItem {
        group_id: String,
        task_id: String,
        item_id: String,
    },
}

/// The message collection is the target of a send. Its recipient belongs in the
/// request digest, never the unique key: changing recipients is a conflict.
pub struct CommandKey {
    pub operation: Operation,
    pub key_hash: Hash,
    /// Explicit confirmation of the exact audience for a new mixed broadcast.
    pub roster_version: Option<String>,
    /// Identifies this request for audit, never part of the idempotency scope.
    pub request_id: Uuid,
}

impl CommandKey {
    pub fn new(operation: Operation, key: &str, request_id: Uuid) -> Result<Self> {
        let valid = match &operation {
            Operation::SendMessage { group_id } => identifier(group_id),
            Operation::ClaimItem {
                group_id,
                task_id,
                item_id,
            } => identifier(group_id) && identifier(task_id) && identifier(item_id),
        };
        if !valid || !valid_key(key) {
            return Err(Error::Invalid);
        }
        Ok(Self {
            operation,
            key_hash: Sha256::digest(key).into(),
            roster_version: None,
            request_id,
        })
    }

    pub fn group(&self) -> &str {
        match &self.operation {
            Operation::SendMessage { group_id } | Operation::ClaimItem { group_id, .. } => group_id,
        }
    }

    pub fn name(&self) -> &'static str {
        match self.operation {
            Operation::SendMessage { .. } => "send_message",
            Operation::ClaimItem { .. } => "claim_item",
        }
    }

    pub fn target(&self) -> String {
        match &self.operation {
            Operation::SendMessage { .. } => "messages".into(),
            Operation::ClaimItem {
                task_id, item_id, ..
            } => format!("tasks/{task_id}/items/{item_id}"),
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Claim {
    pub item_version: i64,
    pub plan_rev: String,
}

#[derive(Serialize, Deserialize, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Receipt {
    Accepted {
        message_id: Uuid,
        thread_id: Uuid,
    },
    Claimed {
        item_id: String,
        item_version: i64,
        assignment_epoch: i64,
    },
}

#[derive(Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Resolution {
    Committed { result: Receipt },
    Unknown,
}

/// The store publishes only to the audience fixed by the authorized write.
/// A partial delivery or event batch is never a successful transaction.
pub struct Change {
    pub receipt: Receipt,
    pub expected_events: u64,
}

#[async_trait]
pub trait Store: Sync {
    type Transaction: Transaction;

    /// Authenticate and lock current grants before consulting any receipt.
    async fn begin(&self, session: &SessionKey, key: CommandKey) -> Result<Self::Transaction>;
}

#[async_trait]
pub trait Transaction: Send + Sized {
    async fn lookup(&mut self) -> Result<Option<Receipt>>;
    async fn reserve(&mut self, digest: Hash) -> Result<Option<Receipt>>;
    async fn insert_message(&mut self, message: &SendMessage) -> Result<Change>;
    async fn lock_item(&mut self, plan_rev: &str) -> Result<Item>;
    async fn assign(&mut self, claimed: Item) -> Result<Change>;
    async fn record_receipt_audit_and_event(&mut self, change: &Change) -> Result<()>;
    async fn commit(self) -> Result<()>;
}

pub async fn resolve(
    store: &impl Store,
    session: &SessionKey,
    key: CommandKey,
) -> Result<Resolution> {
    let mut tx = store.begin(session, key).await?;
    let result = tx.lookup().await?;
    tx.commit().await?;
    Ok(match result {
        Some(result) => Resolution::Committed { result },
        None => Resolution::Unknown,
    })
}

pub enum Command {
    Send(SendMessage),
    Claim(Claim),
}

pub async fn execute(
    store: &impl Store,
    session: &SessionKey,
    key: CommandKey,
    mut command: Command,
) -> Result<Receipt> {
    // Serialize only the typed intent. Field order, transport headers, session
    // rotation and omitted vs. null reply_to do not change an operation.
    let intent = match (&key.operation, &mut command) {
        (Operation::SendMessage { .. }, Command::Send(msg)) => {
            if !identifier(msg.target.id())
                || !msg.task_id.as_deref().is_none_or(identifier)
                || !msg.normalize()
            {
                return Err(Error::Invalid);
            }
            serde_json::to_vec(msg)
        }
        (Operation::ClaimItem { .. }, Command::Claim(claim))
            if identifier(&claim.plan_rev) && claim.item_version > 0 =>
        {
            serde_json::to_vec(claim)
        }
        _ => return Err(Error::Invalid),
    }
    .map_err(|_| Error::Invalid)?;
    // Preserve the v1 digest for callers without a roster precondition.
    let mut digest = Sha256::new().chain_update(intent);
    if let Some(version) = &key.roster_version {
        digest.update(b"\0roster:");
        digest.update(version);
    }
    let mut tx = store.begin(session, key).await?;
    if let Some(previous) = tx.reserve(digest.finalize().into()).await? {
        // Check the receipt before any version preconditions: a successful
        // claim has already advanced the item version.
        tx.commit().await?;
        return Ok(previous);
    }

    let result = match command {
        Command::Send(msg) => tx.insert_message(&msg).await?,
        Command::Claim(claim) => {
            let item = tx.lock_item(&claim.plan_rev).await?;
            let claimed = item
                .transition(claim.item_version, item.assignment_epoch, Action::Claim)
                .map_err(|e| match e {
                    Rejection::Stale => Error::Stale,
                    _ => Error::ClaimConflict,
                })?;
            tx.assign(claimed).await?
        }
    };
    tx.record_receipt_audit_and_event(&result).await?;
    tx.commit().await?;
    Ok(result.receipt)
}
