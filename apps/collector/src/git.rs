//! Read Git objects, never the worktree. No checkout, filters, hooks or network.

use std::{
    fs,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use ant_ports::{Error, Kind, Result};

use crate::local::{MAX_BYTES, Source, regular_file};

const REF: &str = "refs/heads/main";
const CASE: &str = "armory/pd/core-12.md";

fn object_id(value: &str) -> bool {
    matches!(value.len(), 40 | 64)
        && value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

#[derive(Clone)]
pub struct Repository {
    root: PathBuf,
    source: Source,
}

pub struct Blob {
    repo: Repository,
    oid: Option<String>,
    pub asset_id: String,
    pub kind: Kind,
    pub locator: String,
}

impl Repository {
    pub fn open(root: &Path, source: Source) -> Result<Self> {
        // The fixture is a standalone repository, not a linked worktree,
        // shared object database, or partial clone.
        for path in [".git", ".git/objects", ".git/refs", ".git/refs/heads"] {
            if !fs::symlink_metadata(root.join(path))
                .map_err(|_| Error::Unavailable)?
                .is_dir()
            {
                return Err(Error::InvalidManifest);
            }
        }
        for path in [
            ".git/HEAD",
            ".git/refs/heads/main",
            ".git/packed-refs",
            ".git/objects/info",
            ".git/objects/pack",
            ".git/info",
            ".git/logs",
            ".git/logs/refs",
            ".git/logs/refs/heads",
            ".git/logs/refs/heads/main",
        ] {
            match fs::symlink_metadata(root.join(path)) {
                Ok(meta) if meta.is_file() || meta.is_dir() => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(Error::InvalidManifest),
            }
        }
        for path in [
            ".git/commondir",
            ".git/objects/info/alternates",
            ".git/objects/info/http-alternates",
            ".git/info/grafts",
        ] {
            match fs::symlink_metadata(root.join(path)) {
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                _ => return Err(Error::InvalidManifest),
            }
        }
        let config = regular_file(root, ".git/config", 32 * 1024)?;
        let config = std::str::from_utf8(&config)
            .map_err(|_| Error::InvalidManifest)?
            .to_ascii_lowercase();
        if config.contains("include") || config.contains("partialclone") {
            return Err(Error::InvalidManifest);
        }
        Ok(Self {
            root: root.to_owned(),
            source,
        })
    }

    fn git(&self, args: &[&str], limit: usize) -> Result<Vec<u8>> {
        let mut child = Command::new("/usr/bin/git")
            .current_dir(&self.root)
            .env_clear()
            .envs([
                ("PATH", "/usr/bin:/bin"),
                ("LC_ALL", "C"),
                ("GIT_CONFIG_NOSYSTEM", "1"),
                ("GIT_CONFIG_GLOBAL", "/dev/null"),
                ("GIT_ATTR_NOSYSTEM", "1"),
                ("GIT_ALLOW_PROTOCOL", ""),
                ("GIT_NO_LAZY_FETCH", "1"),
                ("GIT_TERMINAL_PROMPT", "0"),
                ("GIT_OPTIONAL_LOCKS", "0"),
            ])
            .args([
                "--git-dir=.git",
                "--no-pager",
                "--no-replace-objects",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "core.fsmonitor=false",
            ])
            .args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|_| Error::Unavailable)?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .expect("piped stdout")
            .take(limit as u64 + 1)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() > limit {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|_| Error::Unavailable)?;
        if bytes.len() > limit {
            return Err(Error::LimitExceeded);
        }
        if !status.success() || read.is_err() {
            return Err(Error::Unavailable);
        }
        Ok(bytes)
    }

    pub fn revision(&self) -> Result<String> {
        let bytes = self.git(&["rev-parse", "--verify", "refs/heads/main^{commit}"], 80)?;
        let revision = std::str::from_utf8(&bytes)
            .map_err(|_| Error::Integrity)?
            .trim();
        if !object_id(revision) {
            return Err(Error::Integrity);
        }
        Ok(revision.to_owned())
    }

    pub fn check_cursor(&self, cursor: &str) -> Result<()> {
        // A cursor must be an actual commit from the registered branch. The
        // local main reflog also covers a deliberate rollback to an older tree.
        if !object_id(cursor) {
            return Err(Error::InvalidManifest);
        }
        for args in [
            &["rev-list", "--max-count=4096", REF][..],
            &["rev-list", "--walk-reflogs", "--max-count=4096", REF][..],
        ] {
            let ids = self.git(args, 4096 * 65)?;
            if ids.split(|b| *b == b'\n').any(|id| id == cursor.as_bytes()) {
                return Ok(());
            }
        }
        Err(Error::StaleBatch)
    }

    // Local comparison can inspect a rollback. Automatic proposals must
    // instead be descendants of the published commit on the pinned tree.
    pub fn check_forward(&self, cursor: &str, head: &str) -> Result<()> {
        if !object_id(cursor) || !object_id(head) {
            return Err(Error::InvalidManifest);
        }
        let ids = self.git(&["rev-list", "--max-count=4096", head], 4096 * 65)?;
        if !ids.split(|b| *b == b'\n').any(|s| s == cursor.as_bytes()) {
            return Err(Error::StaleBatch);
        }
        Ok(())
    }

    pub fn list(&self, revision: &str) -> Result<Vec<Blob>> {
        if !object_id(revision) {
            return Err(Error::InvalidManifest);
        }
        // Without -r the trailing slash lists direct children only. No diff
        // or similarity search that could read private or unselected blobs.
        let mut args = vec!["ls-tree", "-z", "--full-tree", revision, "--"];
        match self.source {
            Source::GitMethods => args.extend(["armory/pd/", "skills/window/SKILL.md"]),
            Source::TriageInternal => args.push(CASE),
            Source::SvcResults => return Err(Error::InvalidManifest),
        }
        let tree = self.git(&args, MAX_BYTES)?;
        let mut blobs = Vec::new();
        for row in tree.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let row = std::str::from_utf8(row).map_err(|_| Error::InvalidManifest)?;
            let (header, locator) = row.split_once('\t').ok_or(Error::InvalidManifest)?;
            let Some((asset_id, kind)) = classify(self.source, locator) else {
                continue;
            };
            let oid = header
                .strip_prefix("100644 blob ")
                .filter(|s| object_id(s))
                .map(str::to_owned);
            blobs.push(Blob {
                repo: self.clone(),
                oid,
                asset_id,
                kind,
                locator: locator.to_owned(),
            });
        }
        Ok(blobs)
    }
}

fn classify(source: Source, locator: &str) -> Option<(String, Kind)> {
    // Reserve the case path even for explicit --select and local queries.
    // The ordinary method glob must never read the internal case's bytes.
    match source {
        Source::TriageInternal => {
            return (locator == CASE).then(|| ("core-12".into(), Kind::Method));
        }
        Source::GitMethods if locator != CASE => {}
        _ => return None,
    }
    if locator == "skills/window/SKILL.md" {
        return Some(("skill".into(), Kind::ReadOnlySkill));
    }
    let stem = locator.strip_prefix("armory/pd/")?.strip_suffix(".md")?;
    if stem.len() > 96
        || !stem.as_bytes().first()?.is_ascii_alphanumeric()
        || stem.contains("..")
        || !stem
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
    {
        return None;
    }
    Some(match stem {
        "negative" => ("negative".into(), Kind::Counterexample),
        // The synthetic method has two approved historical names. Never
        // identify a document by similarity or silently resolve collisions.
        "window" | "alignment" => ("method".into(), Kind::Method),
        _ => (format!("method.{stem}"), Kind::Method),
    })
}

impl Blob {
    pub fn load(&self) -> Result<String> {
        // Only a selected non-executable regular blob can reach cat-file.
        let oid = self.oid.as_deref().ok_or(Error::InvalidManifest)?;
        let bytes = self.repo.git(&["cat-file", "blob", oid], MAX_BYTES)?;
        let text = String::from_utf8(bytes).map_err(|_| Error::Integrity)?;
        let lower = text.to_ascii_lowercase();
        if text.trim().is_empty()
            || text.starts_with("#!")
            || text
                .chars()
                .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t'))
            || [
                "private key",
                "authorization:",
                "bearer ",
                "password",
                "secret",
                "token",
                "api_key",
                "api-key",
                "://",
                "/home/",
                "/users/",
            ]
            .iter()
            .any(|&pattern| lower.contains(pattern))
        {
            return Err(Error::InvalidManifest);
        }
        if self.kind == Kind::ReadOnlySkill {
            let header = text
                .strip_prefix("---\n")
                .and_then(|body| body.split_once("\n---\n"))
                .ok_or(Error::InvalidManifest)?
                .0;
            let lines: Vec<_> = header.lines().collect();
            if !matches!(lines.as_slice(), ["name: window", description, "allowed-tools: []"]
                if description.starts_with("description: ") && description.len() <= 256)
            {
                return Err(Error::InvalidManifest);
            }
        }
        Ok(text)
    }
}
