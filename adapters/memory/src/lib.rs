//! In-process controlled originals. No implicit latest read, external index or cache.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use ant_ports::{
    Adapter, AdapterInfo, Batch, BuildState, Call, Capability, Citation, Entry, Error, Hit,
    INTERFACE_VERSION, MemoryBackend, Original, ReadScope, Result, Version,
};
use sha2::{Digest, Sha256};

mod objects;
mod snapshot;

pub use objects::ControlledObjectStore;
pub use snapshot::verify_snapshot;

const SNIPPET_CHARS: usize = 160;
const INFO: AdapterInfo = AdapterInfo {
    interface_version: INTERFACE_VERSION,
    capabilities: &[
        Capability::Stage,
        Capability::CheckReady,
        Capability::Publish,
        Capability::ScopedSearch,
        Capability::ExpandVersion,
        Capability::Withdraw,
        Capability::Cleanup,
        Capability::Cancel,
    ],
    max_items: 128,
    max_bytes_per_item: 256 * 1024,
};

fn digest(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

struct Slot {
    entry: Entry,
    text: Option<String>,
    object: Option<objects::Object>,
    withdrawn: bool,
}

struct Build {
    batch: Batch,
    slots: BTreeMap<String, Slot>,
}

#[derive(Default)]
struct Catalog {
    generation: u64,
    policy_rev: u64,
    // Once published or explicitly withdrawn, a revision cannot be rebound.
    sealed_revisions: BTreeSet<String>,
    pending: Option<Build>,
    live: Option<Build>,
}

pub struct ControlledDirectory {
    publisher: String,
    require_objects: bool,
    // Group first: even identical source, asset and revision names cannot collide.
    groups: BTreeMap<String, BTreeMap<String, Catalog>>,
}

impl ControlledDirectory {
    pub fn new(publisher: impl Into<String>) -> Self {
        Self {
            publisher: publisher.into(),
            require_objects: false,
            groups: BTreeMap::new(),
        }
    }

    fn check_writer(&self, call: &Call, version: &Version) -> Result<()> {
        call.check()?;
        if call.subject != self.publisher || call.group_id != version.group_id {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn catalog(&self, version: &Version) -> Option<&Catalog> {
        self.groups.get(&version.group_id)?.get(&version.source_id)
    }

    fn catalog_mut(&mut self, call: &Call, version: &Version) -> Result<&mut Catalog> {
        self.check_writer(call, version)?;
        self.groups
            .get_mut(&version.group_id)
            .and_then(|sources| sources.get_mut(&version.source_id))
            .ok_or(Error::StaleBatch)
    }

    fn visible_slot(&self, scope: &ReadScope, id: &Citation) -> Option<(&Batch, &Slot)> {
        if !scope.grants(id) {
            return None;
        }
        let live = self.catalog(&id.version)?.live.as_ref()?;
        let slot = live.slots.get(&id.asset_id)?;
        if slot.withdrawn
            || slot.entry.citation != *id
            || !slot.entry.audience.contains(scope.call.subject)
        {
            return None;
        }
        Some((&live.batch, slot))
    }

    fn visible(&self, scope: &ReadScope, id: &Citation) -> Option<(&Entry, &str)> {
        let (_, slot) = self.visible_slot(scope, id)?;
        Some((&slot.entry, slot.text.as_deref()?))
    }
}

impl Adapter for ControlledDirectory {
    fn info(&self) -> AdapterInfo {
        INFO
    }
}

impl MemoryBackend for ControlledDirectory {
    fn stage(&mut self, call: &Call, batch: &Batch, approved: &[Entry]) -> Result<()> {
        let version = &batch.target;
        self.check_writer(call, version)?;
        if version.source_id.is_empty() || version.revision.is_empty() {
            return Err(Error::InvalidManifest);
        }
        if approved.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        if self.require_objects {
            objects::check_batch(batch)?;
        }
        let mut slots = BTreeMap::new();
        for entry in approved {
            call.check()?;
            if self.require_objects {
                objects::check_entry(entry)?;
            }
            let id = &entry.citation;
            if !entry.is_valid() || id.version != *version || slots.contains_key(&id.asset_id) {
                return Err(Error::InvalidManifest);
            }
            slots.insert(
                id.asset_id.clone(),
                Slot {
                    entry: entry.clone(),
                    text: None,
                    object: self.require_objects.then(objects::Object::default),
                    withdrawn: false,
                },
            );
        }
        call.check()?;
        let catalog = self
            .groups
            .entry(version.group_id.clone())
            .or_default()
            .entry(version.source_id.clone())
            .or_default();
        if batch.generation <= catalog.generation
            || batch.policy_rev < catalog.policy_rev
            || catalog.sealed_revisions.contains(&version.revision)
        {
            return Err(Error::StaleBatch);
        }
        if self.require_objects {
            // The object key excludes the generation. Never rebind it, even
            // when an unfinished build is superseded by a later attempt.
            catalog.sealed_revisions.insert(version.revision.clone());
        }
        catalog.generation = batch.generation;
        catalog.policy_rev = batch.policy_rev;
        catalog.pending = Some(Build {
            batch: batch.clone(),
            slots,
        });
        Ok(())
    }

    fn put(&mut self, call: &Call, batch: &Batch, original: Original) -> Result<()> {
        let pending = self
            .catalog_mut(call, &batch.target)?
            .pending
            .as_mut()
            .filter(|build| build.batch == *batch)
            .ok_or(Error::StaleBatch)?;
        let slot = pending
            .slots
            .get_mut(&original.entry.citation.asset_id)
            .filter(|slot| slot.entry == original.entry)
            .ok_or(Error::InvalidManifest)?;
        if slot.object.is_some() {
            if slot.text.is_some() {
                return Err(Error::StaleBatch);
            }
            if original.text.is_empty() {
                return Err(Error::InvalidManifest);
            }
        }
        if original.text.len() > INFO.max_bytes_per_item {
            return Err(Error::LimitExceeded);
        }
        if digest(original.text.as_bytes()) != slot.entry.sha256 {
            return Err(Error::Integrity);
        }
        call.check()?;
        slot.text = Some(original.text);
        Ok(())
    }

    fn status(&self, call: &Call, batch: &Batch) -> Result<BuildState> {
        self.check_writer(call, &batch.target)?;
        let catalog = self.catalog(&batch.target).ok_or(Error::StaleBatch)?;
        if catalog.live.as_ref().is_some_and(|b| b.batch == *batch) {
            return Ok(BuildState::Published);
        }
        let pending = catalog
            .pending
            .as_ref()
            .filter(|b| b.batch == *batch)
            .ok_or(Error::StaleBatch)?;
        for slot in pending.slots.values() {
            call.check()?;
            if slot.text.is_none() {
                return Ok(BuildState::Staged);
            }
            if let Some(object) = &slot.object
                && !object.verified()?
            {
                return Ok(BuildState::Staged);
            }
        }
        call.check()?;
        Ok(BuildState::Ready)
    }

    fn publish(&mut self, call: &Call, batch: &Batch) -> Result<()> {
        match self.status(call, batch)? {
            BuildState::Staged => return Err(Error::NotReady),
            BuildState::Published => return Ok(()),
            BuildState::Ready => {}
        }
        let catalog = self.catalog_mut(call, &batch.target)?;
        // Only the application can activate a complete, still-current build.
        catalog
            .sealed_revisions
            .insert(batch.target.revision.clone());
        catalog.live = catalog.pending.take();
        Ok(())
    }

    fn search(&self, scope: &ReadScope, query: &str) -> Result<Vec<Hit>> {
        scope.call.check()?;
        if scope.allowed.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        let mut candidates = scope.candidates().peekable();
        if candidates.peek().is_none() {
            return Ok(Vec::new());
        }
        if query.len() > INFO.max_bytes_per_item {
            return Err(Error::LimitExceeded);
        }
        let mut hits = Vec::new();
        for id in candidates {
            scope.call.check()?;
            let Some((entry, text)) = self.visible(scope, id) else {
                continue;
            };
            if let Some(offset) = text.find(query) {
                hits.push(Hit {
                    citation: id.clone(),
                    kind: entry.kind,
                    snippet: text[offset..].chars().take(SNIPPET_CHARS).collect(),
                });
            }
        }
        scope.call.check()?;
        Ok(hits)
    }

    fn expand(&self, scope: &ReadScope, id: &Citation) -> Result<String> {
        scope.call.check()?;
        if scope.allowed.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        let (_, text) = self.visible(scope, id).ok_or(Error::Denied)?;
        let original = text.to_owned();
        scope.call.check()?;
        Ok(original)
    }

    fn withdraw(&mut self, call: &Call, id: &Citation) -> Result<()> {
        let catalog = self.catalog_mut(call, &id.version)?;
        if let Some(slot) = catalog
            .live
            .as_mut()
            .and_then(|build| build.slots.get_mut(&id.asset_id))
            .filter(|slot| slot.entry.citation == *id)
        {
            slot.withdrawn = true;
        } else if !catalog.pending.as_ref().is_some_and(|build| {
            build.batch.target == id.version && build.slots.contains_key(&id.asset_id)
        }) {
            return Err(Error::Denied);
        }
        // A pending build approved before revocation must not restore the asset.
        catalog.sealed_revisions.insert(id.version.revision.clone());
        catalog.pending = None;
        Ok(())
    }

    fn cleanup(&mut self, call: &Call, id: &Citation) -> Result<()> {
        let live = self
            .catalog_mut(call, &id.version)?
            .live
            .as_mut()
            .filter(|build| build.batch.target == id.version)
            .ok_or(Error::Denied)?;
        let slot = live
            .slots
            .get(&id.asset_id)
            .filter(|slot| slot.withdrawn)
            .ok_or(Error::Denied)?;
        if let Some(object) = &slot.object
            && !object.deleted()?
        {
            return Err(Error::NotReady);
        }
        call.check()?;
        live.slots.remove(&id.asset_id);
        Ok(())
    }
}
