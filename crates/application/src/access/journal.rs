//! Deny-only overlay, independent of the restorable object/grant catalog.

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{Error, Hash, Result};

#[derive(Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revocation {
    /// Subject::port_subject(), covering every view of this membership.
    Membership(String),
    View(Uuid),
    Grant(Uuid),
    Binding(Uuid),
    Approval(Uuid),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Record {
    pub version: u64,
    pub target: Revocation,
    /// First confirmed denial observed by reconciliation, not the unknown
    /// timestamp at which the upstream ACL actually changed.
    pub source_observed_at: Option<i64>,
    pub committed_at: i64,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Checkpoint {
    pub stream: Uuid,
    pub version: u64,
    pub digest: Hash,
}

impl Checkpoint {
    pub fn empty(stream: Uuid) -> Self {
        Self {
            stream,
            version: 0,
            digest: [0; 32],
        }
    }

    fn next(self, record: &Record) -> Result<Self> {
        if self.version.checked_add(1) != Some(record.version)
            || record
                .source_observed_at
                .is_some_and(|t| t > record.committed_at)
        {
            return Err(Error::Unavailable);
        }
        let encoded = serde_json::to_vec(&("ant-revocations-v1", self, record))
            .map_err(|_| Error::Unavailable)?;
        Ok(Self {
            stream: self.stream,
            version: record.version,
            digest: Sha256::digest(encoded).into(),
        })
    }
}

/// The authoritative checkpoint must be obtained independently of the backup
/// being checked. Append must atomically compare the old head, persist the
/// record and advance the head. No empty-log fallback on a missing checkpoint.
pub trait Journal: Send + Sync {
    fn checkpoint(&self) -> Result<Checkpoint>;
    fn records(&self) -> Result<Vec<Record>>;
    fn append(&self, expected: Checkpoint, record: Record, next: Checkpoint) -> Result<()>;
}

#[derive(Clone)]
pub(super) struct State {
    pub head: Checkpoint,
    pub denied: BTreeSet<Revocation>,
}

/// An independently replayed snapshot, shared by all views in the stream.
/// No lock is held across source or memory calls.
pub struct Revocations {
    journal: Arc<dyn Journal>,
    state: Mutex<Option<Arc<State>>>,
}

impl Revocations {
    pub fn replay(stream: Uuid, journal: Arc<dyn Journal>) -> Result<Self> {
        let mut head = Checkpoint::empty(stream);
        let mut denied = BTreeSet::new();
        for record in journal.records()? {
            head = head.next(&record)?;
            if !denied.insert(record.target) {
                return Err(Error::Unavailable);
            }
        }
        if stream.is_nil() || journal.checkpoint()? != head {
            return Err(Error::Unavailable);
        }
        Ok(Self {
            journal,
            state: Mutex::new(Some(Arc::new(State { head, denied }))),
        })
    }

    pub(super) fn current(&self) -> Result<Arc<State>> {
        let slot = self.state.lock().map_err(|_| Error::Unavailable)?;
        let state = slot.as_ref().ok_or(Error::Unavailable)?;
        // A different writer advanced the journal: require a fresh replay.
        if self.journal.checkpoint()? != state.head {
            return Err(Error::Unavailable);
        }
        Ok(Arc::clone(state))
    }

    pub fn revoke(
        &self,
        target: Revocation,
        source_observed_at: Option<i64>,
        committed_at: i64,
    ) -> Result<u64> {
        let mut slot = self.state.lock().map_err(|_| Error::Unavailable)?;
        let state = slot.as_mut().ok_or(Error::Unavailable)?;
        let head = state.head;
        if self.journal.checkpoint()? != head {
            return Err(Error::Unavailable);
        }
        if state.denied.contains(&target) {
            return Ok(head.version);
        }
        let record = Record {
            version: head.version.checked_add(1).ok_or(Error::Unavailable)?,
            target: target.clone(),
            source_observed_at,
            committed_at,
        };
        let next = head.next(&record)?;
        if self.journal.append(head, record, next).is_err() {
            // Unknown commit outcome. Do not serve the previous snapshot.
            *slot = None;
            return Err(Error::Unavailable);
        }
        let state = Arc::make_mut(state);
        state.head = next;
        state.denied.insert(target);
        Ok(next.version)
    }
}
