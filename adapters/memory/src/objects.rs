//! One approved slot, one immutable object. Publication and withdrawal use
//! the directory's pointer; there is no second activation or default grant.

use std::sync::{Mutex, MutexGuard};

use ant_ports::{
    Adapter, AdapterInfo, Batch, Call, Capability, Entry, Error, ObjectStore, ObjectVersion,
    ReadScope, Result,
};

use super::{ControlledDirectory, INFO, Slot, digest};

const OBJECT_CAPABILITIES: &[Capability] = &[
    Capability::PutObject,
    Capability::VerifyObject,
    Capability::ReadObject,
    Capability::DeleteObject,
    Capability::CheckDeleted,
    Capability::Cancel,
];

// Internal pins include compound revisions such as ev-12@r5, not provider paths.
fn check_id(id: &str) -> Result<()> {
    if id.len() > 128 {
        return Err(Error::LimitExceeded);
    }
    if matches!(id, "" | "." | "..")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._:-@".contains(&b))
    {
        return Err(Error::InvalidManifest);
    }
    Ok(())
}

pub(super) fn check_batch(batch: &Batch) -> Result<()> {
    if batch.generation == 0 || batch.policy_rev == 0 {
        return Err(Error::StaleBatch);
    }
    check_id(&batch.target.group_id)?;
    check_id(&batch.target.source_id)?;
    check_id(&batch.target.revision)
}

pub(super) fn check_entry(entry: &Entry) -> Result<()> {
    check_id(&entry.citation.asset_id)?;
    if entry.audience.len() > INFO.max_items {
        return Err(Error::LimitExceeded);
    }
    for subject in &entry.audience {
        // Subjects are opaque effective identities, not necessarily agent IDs.
        if subject.len() > 128 {
            return Err(Error::LimitExceeded);
        }
        if subject.trim().is_empty() || subject.chars().any(char::is_control) {
            return Err(Error::InvalidManifest);
        }
    }
    Ok(())
}

#[derive(Default)]
enum State {
    #[default]
    Missing,
    Stored {
        bytes: Vec<u8>,
        verified: bool,
    },
    Deleted,
}

#[derive(Default)]
pub(super) struct Object(Mutex<State>);

impl Object {
    fn lock(&self) -> Result<MutexGuard<'_, State>> {
        self.0.lock().map_err(|_| Error::Unavailable)
    }

    pub(super) fn verified(&self) -> Result<bool> {
        Ok(matches!(
            *self.lock()?,
            State::Stored { verified: true, .. }
        ))
    }

    pub(super) fn deleted(&self) -> Result<bool> {
        Ok(matches!(*self.lock()?, State::Deleted))
    }
}

impl Slot {
    fn lock_object(&self) -> Result<MutexGuard<'_, State>> {
        self.object.as_ref().ok_or(Error::Denied)?.lock()
    }
}

/// A synchronous, batch-bound `ObjectStore` view. ObjectVersion names the
/// asset and revision; the batch fixes group, source, generation and policy.
/// The writer has no read grant. A reader borrows one exact application scope.
pub struct ControlledObjectStore<'a> {
    directory: &'a ControlledDirectory,
    batch: &'a Batch,
    scope: Option<ReadScope<'a>>,
}

impl ControlledDirectory {
    /// In this mode every approved original needs a separate verified object
    /// before the directory can be published, including after a partial upload.
    pub fn with_objects(publisher: impl Into<String>) -> Self {
        Self {
            require_objects: true,
            ..Self::new(publisher)
        }
    }

    pub fn object_writer<'a>(&'a self, batch: &'a Batch) -> ControlledObjectStore<'a> {
        ControlledObjectStore {
            directory: self,
            batch,
            scope: None,
        }
    }

    pub fn object_reader<'a>(
        &'a self,
        batch: &'a Batch,
        scope: ReadScope<'a>,
    ) -> ControlledObjectStore<'a> {
        ControlledObjectStore {
            directory: self,
            batch,
            scope: Some(scope),
        }
    }
}

impl Adapter for ControlledObjectStore<'_> {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            capabilities: if self.directory.require_objects {
                OBJECT_CAPABILITIES
            } else {
                &[]
            },
            ..INFO
        }
    }
}

impl ControlledObjectStore<'_> {
    fn writer_slot(&self, call: &Call, key: &ObjectVersion) -> Result<(&Slot, bool)> {
        let target = &self.batch.target;
        self.directory.check_writer(call, target)?;
        if self.scope.is_some() || key.version != target.revision {
            return Err(Error::Denied);
        }
        let catalog = self.directory.catalog(target).ok_or(Error::Denied)?;
        let live = catalog.live.as_ref().filter(|b| b.batch == *self.batch);
        let slot = live
            .or_else(|| catalog.pending.as_ref().filter(|b| b.batch == *self.batch))
            .and_then(|build| build.slots.get(key.object_id))
            .ok_or(Error::Denied)?;
        Ok((slot, live.is_some()))
    }
}

impl ObjectStore for ControlledObjectStore<'_> {
    fn put(&self, call: &Call, key: &ObjectVersion, bytes: &[u8]) -> Result<()> {
        let (slot, published) = self.writer_slot(call, key)?;
        if bytes.is_empty() {
            return Err(Error::InvalidManifest);
        }
        if bytes.len() > INFO.max_bytes_per_item {
            return Err(Error::LimitExceeded);
        }
        let mut state = slot.lock_object()?;
        if published || !matches!(*state, State::Missing) {
            return Err(Error::StaleBatch);
        }
        if digest(bytes) != slot.entry.sha256 {
            return Err(Error::Integrity);
        }
        let bytes = bytes.to_vec();
        call.check()?;
        *state = State::Stored {
            bytes,
            verified: false,
        };
        Ok(())
    }

    fn verify(&self, call: &Call, key: &ObjectVersion, sha256: &[u8; 32]) -> Result<()> {
        let (slot, _) = self.writer_slot(call, key)?;
        let mut state = slot.lock_object()?;
        let State::Stored { bytes, verified } = &mut *state else {
            return Err(Error::NotReady);
        };
        if *sha256 != slot.entry.sha256 || digest(bytes) != *sha256 {
            return Err(Error::Integrity);
        }
        call.check()?;
        *verified = true;
        Ok(())
    }

    fn read(&self, call: &Call, key: &ObjectVersion) -> Result<Vec<u8>> {
        call.check()?;
        let scope = self.scope.ok_or(Error::Denied)?;
        scope.call.check()?;
        if scope.call.subject != call.subject || scope.call.group_id != call.group_id {
            return Err(Error::Denied);
        }
        if scope.allowed.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        // Resolve only from the caller's exact grants, never from the set of
        // staged objects. Both ports use the same live pin and audience check.
        let pin = scope
            .candidates()
            .find(|id| {
                id.version == self.batch.target
                    && id.asset_id == key.object_id
                    && id.version.revision == key.version
            })
            .ok_or(Error::Denied)?;
        let (active, slot) = self
            .directory
            .visible_slot(&scope, pin)
            .ok_or(Error::Denied)?;
        if active != self.batch {
            return Err(Error::Denied);
        }
        let state = slot.lock_object()?;
        let State::Stored {
            bytes,
            verified: true,
        } = &*state
        else {
            return Err(Error::Denied);
        };
        if digest(bytes) != slot.entry.sha256 {
            return Err(Error::Integrity);
        }
        let bytes = bytes.clone();
        scope.call.check()?;
        call.check()?;
        Ok(bytes)
    }

    fn delete(&self, call: &Call, key: &ObjectVersion) -> Result<()> {
        let (slot, published) = self.writer_slot(call, key)?;
        // Withdraw the directory pin before removing published bytes.
        if published && !slot.withdrawn {
            return Err(Error::Denied);
        }
        let mut state = slot.lock_object()?;
        call.check()?;
        *state = State::Deleted;
        Ok(())
    }

    fn is_deleted(&self, call: &Call, key: &ObjectVersion) -> Result<bool> {
        let (slot, _) = self.writer_slot(call, key)?;
        let deleted = slot.object.as_ref().ok_or(Error::Denied)?.deleted()?;
        call.check()?;
        Ok(deleted)
    }
}
