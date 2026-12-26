use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::Read,
    path::{Component, Path, PathBuf},
    sync::atomic::AtomicBool,
    time::{Duration, Instant},
};

use ant_knowledge::{PinnedDocument, SelectedSource};
use ant_ports::{
    Adapter, Call, Capability, Citation, Entry, Error, Kind, KnowledgeSource, ReadScope, Result,
    Version,
};
use clap::{Args, ValueEnum};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{git, summary};

pub const MAX_BYTES: usize = 256 * 1024;
pub const MAX_ITEMS: usize = 64; // two complete trees fit the 128-entry port

#[derive(Clone, Copy, ValueEnum)]
pub enum Source {
    GitMethods,
    SvcResults,
    TriageInternal,
}

impl Source {
    pub fn id(self) -> &'static str {
        match self {
            Self::GitMethods => "git-methods",
            Self::SvcResults => "svc-results",
            Self::TriageInternal => "triage-internal",
        }
    }

    pub fn group(self) -> &'static str {
        match self {
            Self::GitMethods | Self::SvcResults => "pd-routing",
            Self::TriageInternal => "triage-core",
        }
    }

    pub fn mode(self) -> &'static str {
        match self {
            Self::GitMethods | Self::TriageInternal => "snapshot",
            Self::SvcResults => "summary",
        }
    }

    fn registered(self, id: &str) -> bool {
        match self {
            Self::GitMethods => matches!(id, "method" | "negative" | "skill"),
            Self::SvcResults => matches!(id, "full" | "steady"),
            Self::TriageInternal => id == "core-12",
        }
    }
}

#[derive(Args)]
pub struct Input {
    /// Explicit synthetic source. No auto-discovery or ambient workspace.
    #[arg(long, value_enum)]
    pub source: Source,
    /// Operator-approved local directory (never a URL or a server-supplied path).
    #[arg(long)]
    root: PathBuf,
    /// Exact local asset ID. Repeat for a subset. New files require selection.
    #[arg(long, value_name = "ASSET_ID")]
    select: Vec<String>,
    /// Refuse if the current revision differs from the one inspected.
    #[arg(long)]
    revision: Option<String>,
}

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Item {
    pub asset_id: String,
    pub digest: String,
    pub size_bytes: usize,
    kind: String,
    locator: String,
}

pub struct Manifest {
    pub source_revision: String,
    pub selected: Vec<Item>,
    pub manifest_digest: String,
}

pub fn hex_digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub fn manifest_digest(revision: &str, selected: &[Item]) -> Result<String> {
    let mut value = json!({"source_revision": revision, "selected": selected});
    value.sort_all_objects();
    let bytes = serde_json::to_vec(&value).map_err(|_| Error::InvalidManifest)?;
    Ok(hex_digest(&bytes))
}

pub fn regular_file(root: &Path, relative: &str, limit: usize) -> Result<Vec<u8>> {
    let mut path = root.to_path_buf();
    let mut parts = Path::new(relative).components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(Error::InvalidManifest);
        };
        path.push(name);
        let meta = fs::symlink_metadata(&path).map_err(|_| Error::Unavailable)?;
        if parts.peek().is_some() {
            if !meta.is_dir() {
                return Err(Error::InvalidManifest);
            }
            continue;
        }
        if !meta.is_file() {
            return Err(Error::InvalidManifest);
        }
        if meta.len() > limit as u64 {
            return Err(Error::LimitExceeded);
        }
        let file = File::open(&path).map_err(|_| Error::Unavailable)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let actual = file.metadata().map_err(|_| Error::Unavailable)?;
            if actual.nlink() != 1 || actual.ino() != meta.ino() || actual.dev() != meta.dev() {
                return Err(Error::InvalidManifest);
            }
        }
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        return if bytes.len() <= limit {
            Ok(bytes)
        } else {
            Err(Error::LimitExceeded)
        };
    }
    Err(Error::InvalidManifest)
}

enum Store {
    Git(git::Repository),
    Summaries(PathBuf),
}

impl Store {
    fn open(input: &Input) -> Result<Self> {
        if input
            .root
            .components()
            .any(|part| part == Component::ParentDir)
            || !fs::symlink_metadata(&input.root)
                .map_err(|_| Error::Unavailable)?
                .is_dir()
        {
            return Err(Error::InvalidManifest);
        }
        let root = input.root.canonicalize().map_err(|_| Error::Unavailable)?;
        if root.parent().is_none()
            || root
                .components()
                .any(|part| part.as_os_str().to_string_lossy().starts_with('.'))
        {
            return Err(Error::InvalidManifest);
        }
        match input.source {
            Source::GitMethods | Source::TriageInternal => {
                Ok(Self::Git(git::Repository::open(&root, input.source)?))
            }
            Source::SvcResults => Ok(Self::Summaries(root)),
        }
    }

    fn revision(&self) -> Result<String> {
        match self {
            Self::Git(repo) => repo.revision(),
            Self::Summaries(_) => Ok(summary::REVISION.to_owned()),
        }
    }

    fn documents(&self, revision: &str) -> Result<Vec<Document>> {
        match self {
            Self::Git(repo) => Ok(repo
                .list(revision)?
                .into_iter()
                .map(Document::Git)
                .collect()),
            Self::Summaries(root) if revision == summary::REVISION => Ok(summary::REPORTS
                .into_iter()
                .map(|report| Document::Summary(root.clone(), report))
                .collect()),
            Self::Summaries(_) => Err(Error::StaleBatch),
        }
    }
}

enum Document {
    Git(git::Blob),
    Summary(PathBuf, summary::Report),
}

impl Document {
    fn id(&self) -> &str {
        match self {
            Self::Git(blob) => &blob.asset_id,
            Self::Summary(_, report) => report.asset_id,
        }
    }

    fn kind(&self) -> Kind {
        match self {
            Self::Git(blob) => blob.kind,
            Self::Summary(..) => Kind::Summary,
        }
    }
}

impl PinnedDocument for Document {
    fn locator(&self) -> &str {
        match self {
            Self::Git(blob) => &blob.locator,
            Self::Summary(_, report) => report.locator,
        }
    }

    fn load(&self) -> Result<String> {
        match self {
            Self::Git(blob) => blob.load(),
            Self::Summary(root, report) => report.load(root),
        }
    }
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Method => "method",
        Kind::Counterexample => "counterexample",
        Kind::ReadOnlySkill => "skill",
        Kind::Summary => "summary",
    }
}

#[derive(Clone, Copy)]
pub enum Purpose<'a> {
    Local,
    Compare {
        since: &'a str,
        event: Option<&'a str>,
    },
    Follow {
        since: &'a str,
        event: Option<&'a str>,
        ids: &'a [String],
    },
    Preview,
    Upload {
        revision: &'a str,
        selected: &'a [Item],
    },
}

pub struct Snapshot {
    source: Source,
    store: Store,
    version: Version,
    call: Call<'static>,
    allowed: BTreeSet<Citation>,
    metadata: BTreeMap<Citation, Item>,
    adapter: SelectedSource<Document>,
}

impl Snapshot {
    pub fn open(input: &Input, purpose: Purpose<'_>) -> Result<Self> {
        static CANCELLED: AtomicBool = AtomicBool::new(false);
        let call = Call {
            group_id: input.source.group(),
            subject: "local-site-reader",
            deadline: Instant::now() + Duration::from_secs(60),
            cancelled: &CANCELLED,
        };
        let mut wanted: BTreeSet<_> = input.select.iter().map(String::as_str).collect();
        if wanted.len() != input.select.len() || wanted.len() > MAX_ITEMS {
            return Err(Error::InvalidManifest);
        }
        let store = Store::open(input)?;
        let version = Version {
            source_id: input.source.id().into(),
            group_id: call.group_id.into(),
            revision: store.revision()?,
        };
        if input
            .revision
            .as_ref()
            .is_some_and(|r| *r != version.revision)
        {
            return Err(Error::StaleBatch);
        }
        let mut baseline = None;
        match purpose {
            Purpose::Compare { since, event } | Purpose::Follow { since, event, .. } => {
                // Events are hints only. The registered local ref is authoritative.
                if event.is_some_and(|e| e != version.revision) {
                    return Err(Error::StaleBatch);
                }
                if let Purpose::Follow { ids, .. } = purpose {
                    let Store::Git(repo) = &store else {
                        return Err(Error::Denied);
                    };
                    let previous: BTreeSet<_> = ids.iter().map(String::as_str).collect();
                    // A partial local selection must not report other assets as
                    // deleted. The server cannot expand the local allowlist.
                    if ids.is_empty()
                        || ids.len() > MAX_ITEMS
                        || ids.len() != previous.len()
                        || (!wanted.is_empty() && wanted != previous)
                        || (wanted.is_empty()
                            && previous.iter().any(|id| !input.source.registered(id)))
                    {
                        return Err(Error::Denied);
                    }
                    repo.check_forward(since, &version.revision)?;
                    wanted = previous;
                } else if let Store::Git(repo) = &store {
                    repo.check_cursor(since)?;
                }
                baseline = Some(Version {
                    revision: since.into(),
                    ..version.clone()
                });
            }
            Purpose::Upload { revision, selected } => {
                if revision != version.revision {
                    return Err(Error::StaleBatch);
                }
                let approved: BTreeSet<_> = selected.iter().map(|s| s.asset_id.as_str()).collect();
                if approved.len() != selected.len()
                    || (!wanted.is_empty() && wanted != approved)
                    || (wanted.is_empty() && approved.iter().any(|id| !input.source.registered(id)))
                {
                    return Err(Error::Denied);
                }
                wanted = approved;
            }
            _ => {}
        }
        let mut handles = Vec::new();
        let mut metadata = BTreeMap::new();
        for target in std::iter::once(&version).chain(baseline.iter().filter(|b| **b != version)) {
            let mut count = 0;
            for doc in store.documents(&target.revision)? {
                let chosen = if !wanted.is_empty() || matches!(purpose, Purpose::Upload { .. }) {
                    wanted.contains(doc.id())
                } else {
                    matches!(purpose, Purpose::Local | Purpose::Compare { .. })
                        || input.source.registered(doc.id())
                };
                if !chosen {
                    continue;
                }
                call.check()?;
                count += 1;
                if count > MAX_ITEMS {
                    return Err(Error::LimitExceeded);
                }
                let text = doc.load()?;
                let citation = Citation {
                    version: target.clone(),
                    asset_id: doc.id().into(),
                };
                let digest = Sha256::digest(text.as_bytes());
                let entry = Entry {
                    citation: citation.clone(),
                    kind: doc.kind(),
                    audience: [call.subject.to_owned()].into(),
                    sha256: digest.into(),
                };
                let item = Item {
                    asset_id: doc.id().into(),
                    kind: kind_name(entry.kind).into(),
                    size_bytes: text.len(),
                    digest: format!("{digest:x}"),
                    locator: doc.locator().into(),
                };
                if metadata.insert(citation, item).is_some() {
                    return Err(Error::InvalidManifest);
                }
                handles.push((entry, doc));
            }
        }
        if wanted.iter().any(|id| {
            !metadata.keys().any(|key| {
                key.asset_id == *id
                    && (!matches!(purpose, Purpose::Follow { .. })
                        || Some(&key.version) == baseline.as_ref())
            })
        }) {
            return Err(Error::InvalidManifest);
        }
        let mut adapter = SelectedSource::new(handles)?;
        adapter.info().require(&[
            Capability::Preview,
            Capability::ReadVersion,
            Capability::Authorize,
        ])?;
        if let Some(before) = baseline {
            adapter = adapter.comparing(before, version.clone())?;
        }
        let snapshot = Self {
            source: input.source,
            store,
            version,
            call,
            allowed: metadata.keys().cloned().collect(),
            metadata,
            adapter,
        };
        snapshot.check_current()?;
        Ok(snapshot)
    }

    fn scope(&self) -> ReadScope<'_> {
        ReadScope {
            call: self.call,
            allowed: &self.allowed,
        }
    }

    pub fn check_current(&self) -> Result<()> {
        self.call.check()?;
        if self.store.revision()? != self.version.revision {
            return Err(Error::StaleBatch);
        }
        // The directory has no atomic ref to re-resolve. Recheck every
        // selected projection, including batches acknowledged on a prior lease.
        if matches!(self.store, Store::Summaries(_)) {
            for id in &self.allowed {
                self.adapter.read(&self.scope(), id)?;
            }
        }
        self.call.check()
    }

    pub fn manifest(&self) -> Result<Manifest> {
        let mut selected: Vec<_> = self
            .adapter
            .preview(&self.scope())?
            .into_iter()
            .filter(|entry| entry.citation.version == self.version)
            .map(|entry| self.metadata[&entry.citation].clone())
            .collect();
        selected.sort_by(|a, b| a.asset_id.as_bytes().cmp(b.asset_id.as_bytes()));
        let source_revision = self.version.revision.clone();
        let manifest_digest = manifest_digest(&source_revision, &selected)?;
        Ok(Manifest {
            source_revision,
            selected,
            manifest_digest,
        })
    }

    pub fn read(&self, item: &Item) -> Result<String> {
        let id = Citation {
            version: self.version.clone(),
            asset_id: item.asset_id.clone(),
        };
        if self.metadata.get(&id) != Some(item) {
            return Err(Error::Integrity);
        }
        Ok(self.adapter.read(&self.scope(), &id)?.text)
    }

    pub fn scan(&self) -> Result<Value> {
        let m = self.manifest()?;
        let (agents, task) = match self.source {
            Source::GitMethods => (json!(["route-a", "cache-b", "review-c"]), None),
            Source::SvcResults => (json!(["route-a", "cache-b"]), Some("t-42")),
            Source::TriageInternal => (json!(["case-owner"]), None),
        };
        Ok(json!({
            "local_only": true, "source_id": self.source.id(), "mode": self.source.mode(),
            "group_id": self.source.group(), "task_id": task, "audience_limit": agents, "model": false,
            "source_revision": m.source_revision, "manifest_digest": m.manifest_digest,
            "selected": m.selected
        }))
    }

    pub fn query(&self, text: &str) -> Result<Value> {
        self.adapter.info().require(&[Capability::InPlaceSearch])?;
        let hits: Vec<_> = self
            .adapter
            .search(&self.scope(), text)?
            .into_iter()
            .map(|h| {
                json!({"asset_id": h.citation.asset_id, "kind": kind_name(h.kind),
                            "snippet": h.snippet})
            })
            .collect();
        self.check_current()?;
        Ok(json!({"local_only": true, "source_revision": self.version.revision, "hits": hits}))
    }

    pub fn changes(&self, since: &str) -> Result<Value> {
        self.adapter
            .info()
            .require(&[Capability::Changes, Capability::Tombstones])?;
        let scope = self.scope();
        let updated = self.adapter.changes(&scope, since)?;
        let mut removed = self.adapter.tombstones(&scope, since)?;
        let mut changes = Vec::new();
        for entry in &updated {
            let item = &self.metadata[&entry.citation];
            let mut old = entry.citation.clone();
            old.version.revision = since.into();
            let previous = self.metadata.get(&old).or_else(|| {
                // Unregistered names have path-derived IDs. Correlate only a
                // unique byte-for-byte move within this authorized selection.
                // This is a local hint, never an ACL or citation rewrite.
                let same = |e: &&Entry| e.kind == entry.kind && e.sha256 == entry.sha256;
                if updated.iter().filter(same).count() != 1 {
                    return None;
                }
                let mut matches = removed.iter().enumerate().filter_map(|(i, id)| {
                    let prev = &self.metadata[id];
                    (prev.kind == item.kind && prev.digest == item.digest).then_some(i)
                });
                let index = matches.next()?;
                if matches.next().is_some() {
                    return None;
                }
                self.metadata.get(&removed.remove(index))
            });
            let change = match previous {
                None => json!({"change": "add", "item": item}),
                Some(prev) if prev.locator != item.locator => {
                    json!({"change": "rename", "from": prev.locator,
                           "from_asset_id": prev.asset_id, "item": item})
                }
                Some(_) => json!({"change": "update", "item": item}),
            };
            changes.push(change);
        }
        for id in removed {
            changes.push(json!({"change": "delete", "asset_id": id.asset_id}));
        }
        self.check_current()?;
        Ok(
            json!({"local_only": true, "source_id": self.source.id(), "since": since,
                  "source_revision": self.version.revision, "changes": changes}),
        )
    }
}
