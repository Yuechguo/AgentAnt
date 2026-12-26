use std::collections::BTreeSet;

use crate::{Adapter, Call, Capability, Result};

/// Pinned source revision. No provider URI, file path, alias or "latest" lookup.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub group_id: String,
    pub source_id: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Citation {
    pub version: Version,
    pub asset_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Method,
    Counterexample,
    ReadOnlySkill,
    Summary,
}

/// Internal, body-free approval metadata. Never expose the audience in a hit.
#[derive(Clone, PartialEq, Eq)]
pub struct Entry {
    pub citation: Citation,
    pub kind: Kind,
    pub audience: BTreeSet<String>,
    pub sha256: [u8; 32],
}

impl Entry {
    pub fn is_valid(&self) -> bool {
        let version = &self.citation.version;
        !version.group_id.is_empty()
            && !version.source_id.is_empty()
            && !version.revision.is_empty()
            && !self.citation.asset_id.is_empty()
            && !self.audience.is_empty()
            && !self.audience.contains("")
    }
}

pub struct Original {
    pub entry: Entry,
    pub text: String,
}

pub struct Hit {
    pub citation: Citation,
    pub kind: Kind,
    pub snippet: String,
}

/// Fresh, exact grants for one operation. An empty set never means "all".
#[derive(Clone, Copy)]
pub struct ReadScope<'a> {
    pub call: Call<'a>,
    pub allowed: &'a BTreeSet<Citation>,
}

impl ReadScope<'_> {
    pub fn candidates(&self) -> impl Iterator<Item = &Citation> {
        self.allowed
            .iter()
            .filter(|id| id.version.group_id == self.call.group_id)
    }

    pub fn grants(&self, id: &Citation) -> bool {
        id.version.group_id == self.call.group_id && self.allowed.contains(id)
    }
}

pub trait KnowledgeSource: Adapter {
    fn preview(&self, scope: &ReadScope) -> Result<Vec<Entry>>;
    fn authorize(&self, scope: &ReadScope, id: &Citation) -> Result<()>;
    fn read(&self, scope: &ReadScope, id: &Citation) -> Result<Original>;

    fn changes(&self, scope: &ReadScope, _cursor: &str) -> Result<Vec<Entry>> {
        scope.call.unsupported(Capability::Changes)
    }

    fn tombstones(&self, scope: &ReadScope, _cursor: &str) -> Result<Vec<Citation>> {
        scope.call.unsupported(Capability::Tombstones)
    }

    fn search(&self, scope: &ReadScope, _query: &str) -> Result<Vec<Hit>> {
        scope.call.unsupported(Capability::InPlaceSearch)
    }
}

/// The application assigns increasing generations per group/source and supplies
/// the current approval again at activation. Revisions themselves are opaque.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Batch {
    pub target: Version,
    pub generation: u64,
    pub policy_rev: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BuildState {
    Staged,
    Ready,
    Published,
}

pub trait MemoryBackend: Adapter {
    /// Establish the approved manifest and audience before accepting any body.
    fn stage(&mut self, call: &Call, batch: &Batch, approved: &[Entry]) -> Result<()>;
    fn put(&mut self, call: &Call, batch: &Batch, original: Original) -> Result<()>;
    fn status(&self, call: &Call, batch: &Batch) -> Result<BuildState>;
    /// Explicit platform activation only; completion alone cannot publish.
    fn publish(&mut self, call: &Call, batch: &Batch) -> Result<()>;
    fn search(&self, scope: &ReadScope, query: &str) -> Result<Vec<Hit>>;
    /// A citation is an address, not a grant. Recheck even after a search hit.
    fn expand(&self, scope: &ReadScope, id: &Citation) -> Result<String>;
    fn withdraw(&mut self, call: &Call, id: &Citation) -> Result<()>;
    fn cleanup(&mut self, call: &Call, id: &Citation) -> Result<()>;
}
