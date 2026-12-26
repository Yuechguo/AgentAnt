//! Read-only, explicitly allowlisted files in a trusted immutable snapshot.

#![forbid(unsafe_code)]

mod selected;

pub use selected::{PinnedDocument, SelectedSource};

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use ant_ports::{
    Adapter, AdapterInfo, Capability, Citation, Entry, Error, INTERFACE_VERSION, KnowledgeSource,
    Original, ReadScope, Result,
};
use sha2::{Digest, Sha256};

const INFO: AdapterInfo = AdapterInfo {
    interface_version: INTERFACE_VERSION,
    capabilities: &[
        Capability::Preview,
        Capability::Authorize,
        Capability::ReadVersion,
        Capability::Cancel,
    ],
    max_items: 128,
    max_bytes_per_item: 256 * 1024,
};

pub struct ReadOnlyDirectory {
    root: PathBuf,
    files: BTreeMap<Citation, (Entry, PathBuf)>,
}

impl ReadOnlyDirectory {
    /// Paths are local configuration, never supplied by a reader. No directory scan.
    pub fn new(root: &Path, manifest: impl IntoIterator<Item = (Entry, PathBuf)>) -> Result<Self> {
        let root = root.canonicalize().map_err(|_| Error::Unavailable)?;
        if !root.is_dir() {
            return Err(Error::InvalidManifest);
        }
        let mut files = BTreeMap::new();
        for (entry, path) in manifest {
            if !entry.is_valid()
                || path.as_os_str().is_empty()
                || !path.components().all(|c| matches!(c, Component::Normal(_)))
                || files
                    .insert(entry.citation.clone(), (entry, path))
                    .is_some()
            {
                return Err(Error::InvalidManifest);
            }
        }
        Ok(Self { root, files })
    }

    fn authorized(&self, scope: &ReadScope, id: &Citation) -> Result<&(Entry, PathBuf)> {
        scope.call.check()?;
        if !scope.grants(id) {
            return Err(Error::Denied);
        }
        self.files
            .get(id)
            .filter(|(entry, _)| entry.audience.contains(scope.call.subject))
            .ok_or(Error::Denied)
    }

    fn open(&self, relative: &Path) -> Result<File> {
        let mut path = self.root.clone();
        for part in relative {
            path.push(part);
            let meta = fs::symlink_metadata(&path).map_err(|_| Error::Unavailable)?;
            if meta.is_symlink() || !(meta.is_file() || meta.is_dir()) {
                return Err(Error::InvalidManifest);
            }
        }
        if !path.is_file() {
            return Err(Error::InvalidManifest);
        }
        File::open(path).map_err(|_| Error::Unavailable)
    }
}

impl Adapter for ReadOnlyDirectory {
    fn info(&self) -> AdapterInfo {
        INFO
    }
}

impl KnowledgeSource for ReadOnlyDirectory {
    fn preview(&self, scope: &ReadScope) -> Result<Vec<Entry>> {
        scope.call.check()?;
        if scope.allowed.len() > INFO.max_items {
            return Err(Error::LimitExceeded);
        }
        let mut entries = Vec::new();
        for id in scope.candidates() {
            match self.authorized(scope, id) {
                Ok((entry, _)) => entries.push(entry.clone()),
                Err(Error::Denied) => continue,
                Err(error) => return Err(error),
            }
        }
        scope.call.check()?;
        Ok(entries)
    }

    fn authorize(&self, scope: &ReadScope, id: &Citation) -> Result<()> {
        self.authorized(scope, id).map(|_| ())
    }

    fn read(&self, scope: &ReadScope, id: &Citation) -> Result<Original> {
        let (entry, relative) = self.authorized(scope, id)?;
        let mut bytes = Vec::new();
        self.open(relative)?
            .take(INFO.max_bytes_per_item as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Unavailable)?;
        if bytes.len() > INFO.max_bytes_per_item {
            return Err(Error::LimitExceeded);
        }
        if <[u8; 32]>::from(Sha256::digest(&bytes)) != entry.sha256 {
            return Err(Error::Integrity);
        }
        let text = String::from_utf8(bytes).map_err(|_| Error::Integrity)?;
        scope.call.check()?;
        Ok(Original {
            entry: entry.clone(),
            text,
        })
    }
}
