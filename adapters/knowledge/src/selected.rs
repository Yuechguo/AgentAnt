//! A local, explicitly selected catalog. Handles come from the trusted scanner;
//! callers can only present citations, never paths or Git expressions.

use std::collections::BTreeMap;

use ant_ports::{
    Adapter, AdapterInfo, Capability, Citation, Entry, Error, Hit, KnowledgeSource, Original,
    ReadScope, Result, Version,
};
use sha2::{Digest, Sha256};

const INFO: AdapterInfo = AdapterInfo {
    capabilities: &[
        Capability::Preview,
        Capability::ReadVersion,
        Capability::Authorize,
        Capability::Cancel,
        Capability::InPlaceSearch,
        Capability::Changes,
        Capability::Tombstones,
    ],
    ..super::INFO
};

pub trait PinnedDocument {
    /// Only the scanner knows the bounded, source-specific read operation.
    fn load(&self) -> Result<String>;
    fn locator(&self) -> &str;
}

pub struct SelectedSource<D> {
    items: BTreeMap<Citation, (Entry, D)>,
    comparison: Option<(Version, Version)>,
}

impl<D: PinnedDocument> SelectedSource<D> {
    pub fn new(index: impl IntoIterator<Item = (Entry, D)>) -> Result<Self> {
        let mut items = BTreeMap::new();
        for (entry, document) in index {
            if items.len() == INFO.max_items {
                return Err(Error::LimitExceeded);
            }
            if !entry.is_valid()
                || document.locator().is_empty()
                || items
                    .insert(entry.citation.clone(), (entry, document))
                    .is_some()
            {
                return Err(Error::InvalidManifest);
            }
        }
        Ok(Self {
            items,
            comparison: None,
        })
    }

    /// Both sides must represent the same complete selection rule, including
    /// empty trees. The cursor is a check, not an instruction to read a ref.
    pub fn comparing(mut self, before: Version, after: Version) -> Result<Self> {
        if before.group_id.is_empty()
            || before.source_id.is_empty()
            || before.revision.is_empty()
            || after.revision.is_empty()
            || before.group_id != after.group_id
            || before.source_id != after.source_id
            || self
                .items
                .keys()
                .any(|id| id.version != before && id.version != after)
        {
            return Err(Error::InvalidManifest);
        }
        self.comparison = Some((before, after));
        Ok(self)
    }

    fn versions(&self, scope: &ReadScope, cursor: &str) -> Result<&(Version, Version)> {
        scope.call.check()?;
        let pair = self.comparison.as_ref().ok_or(Error::NotReady)?;
        if scope.call.group_id != pair.0.group_id {
            return Err(Error::Denied);
        }
        if cursor != pair.0.revision {
            return Err(Error::StaleBatch);
        }
        Ok(pair)
    }

    fn allowed(&self, scope: &ReadScope, id: &Citation) -> Option<&(Entry, D)> {
        self.items
            .get(id)
            .filter(|(entry, _)| scope.grants(id) && entry.audience.contains(scope.call.subject))
    }
}

impl<D: PinnedDocument> Adapter for SelectedSource<D> {
    fn info(&self) -> AdapterInfo {
        INFO
    }
}

impl<D: PinnedDocument> KnowledgeSource for SelectedSource<D> {
    fn preview(&self, scope: &ReadScope) -> Result<Vec<Entry>> {
        scope.call.check()?;
        if scope.allowed.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        let entries = scope
            .candidates()
            .filter_map(|id| self.allowed(scope, id).map(|(entry, _)| entry.clone()))
            .collect();
        scope.call.check()?;
        Ok(entries)
    }

    fn authorize(&self, scope: &ReadScope, id: &Citation) -> Result<()> {
        // A previous scan cannot vouch for an offline or changed live item.
        // read() checks both the exact grant and the audience before any I/O.
        self.read(scope, id).map(|_| ())
    }

    fn read(&self, scope: &ReadScope, id: &Citation) -> Result<Original> {
        scope.call.check()?;
        let (entry, document) = self.allowed(scope, id).ok_or(Error::Denied)?;
        let text = document.load()?;
        if text.len() > INFO.max_bytes_per_item {
            return Err(Error::LimitExceeded);
        }
        if <[u8; 32]>::from(Sha256::digest(text.as_bytes())) != entry.sha256 {
            return Err(Error::Integrity);
        }
        scope.call.check()?;
        Ok(Original {
            entry: entry.clone(),
            text,
        })
    }

    fn search(&self, scope: &ReadScope, query: &str) -> Result<Vec<Hit>> {
        scope.call.check()?;
        if query.trim().is_empty() || query.len() > 128 {
            return Err(Error::InvalidManifest);
        }
        let mut hits = Vec::new();
        for entry in self.preview(scope)? {
            let original = self.read(scope, &entry.citation)?;
            if let Some(start) = original.text.find(query) {
                hits.push(Hit {
                    citation: entry.citation,
                    kind: entry.kind,
                    snippet: original.text[start..].chars().take(160).collect(),
                });
            }
        }
        scope.call.check()?;
        Ok(hits)
    }

    fn changes(&self, scope: &ReadScope, cursor: &str) -> Result<Vec<Entry>> {
        let (before, after) = self.versions(scope, cursor)?;
        let mut changes = Vec::new();
        for entry in self.preview(scope)? {
            if entry.citation.version != *after {
                continue;
            }
            let previous = Citation {
                version: before.clone(),
                asset_id: entry.citation.asset_id.clone(),
            };
            let unchanged = self.allowed(scope, &previous).is_some_and(|(old, doc)| {
                old.sha256 == entry.sha256
                    && old.kind == entry.kind
                    && doc.locator() == self.items[&entry.citation].1.locator()
            });
            if !unchanged {
                changes.push(entry);
            }
        }
        scope.call.check()?;
        Ok(changes)
    }

    fn tombstones(&self, scope: &ReadScope, cursor: &str) -> Result<Vec<Citation>> {
        let (before, after) = self.versions(scope, cursor)?;
        let removed = self
            .preview(scope)?
            .into_iter()
            .map(|e| e.citation)
            .filter(|id| {
                id.version == *before
                    && !self.items.contains_key(&Citation {
                        version: after.clone(),
                        asset_id: id.asset_id.clone(),
                    })
            })
            .collect();
        scope.call.check()?;
        Ok(removed)
    }
}
