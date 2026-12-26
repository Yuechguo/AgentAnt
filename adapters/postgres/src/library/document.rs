use super::{AssetRef, number, text, valid_id};
use ant_application::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MemoryRef {
    pub id: Uuid,
    pub version: i64,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Resource {
    path: String,
    body: String,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    pub(super) asset_id: Option<Uuid>,
    pub(super) base_version: Option<String>,
    pub(super) memory: Option<MemoryRef>,
    pub(super) audience: Vec<String>,
    pub(super) reviewer: String,
    #[serde(default)]
    pub(super) dependencies: Vec<AssetRef>,
    pub(super) kind: String,
    name: String,
    #[serde(default)]
    trigger: String,
    body: String,
    verification: String,
    counterexample: String,
    #[serde(default)]
    resources: Vec<Resource>,
    #[serde(default)]
    allow_bind: bool,
    #[serde(default)]
    allow_install: bool,
}

// Files are inert text, not archive members or caller-selected destinations.
// Keep this subset portable, including case-insensitive Windows filesystems.
fn safe_path(path: &str) -> bool {
    let Some(stem) = path.strip_suffix(".txt") else {
        return false;
    };
    (1..=48).contains(&stem.len())
        && stem.as_bytes()[0].is_ascii_lowercase()
        && stem
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c))
        && !matches!(stem, "aux" | "con" | "prn" | "nul")
        && !["com", "lpt"].iter().any(|&p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        })
}

// This is a prose-only format, not a scripting or templating interface.
// Text is untrusted even after validation: no tool/command/executable fields.
fn prose(s: &str) -> bool {
    s.chars()
        .all(|c| c.is_alphanumeric() || " \n-_,.!?:()[]，。！？：、（）《》“”‘’；".contains(c))
        && !s.contains("---")
        && !s.contains("::")
        && s.lines().all(|line| {
            let word = line
                .trim_start_matches([' ', '-'])
                .split([' ', ':', '('])
                .next()
                .unwrap_or("");
            !matches!(
                word.to_ascii_lowercase().as_str(),
                "sh" | "bash"
                    | "zsh"
                    | "cmd"
                    | "powershell"
                    | "pwsh"
                    | "python"
                    | "python3"
                    | "node"
                    | "perl"
                    | "ruby"
                    | "curl"
                    | "wget"
                    | "sudo"
                    | "chmod"
                    | "rm"
                    | "exec"
                    | "eval"
                    | "source"
                    | "hooks"
                    | "allowed-tools"
                    | "script"
                    | "run"
            )
        })
}

fn sha256(body: &str) -> String {
    format!("{:x}", Sha256::digest(body.as_bytes()))
}

impl Draft {
    pub(super) fn normalize(&mut self, author: &str) -> Result<()> {
        self.audience.sort();
        self.dependencies.sort();
        self.resources.sort_by(|a, b| a.path.cmp(&b.path));
        if self.asset_id.is_some() != self.base_version.is_some()
            || self.memory.as_ref().is_some_and(|m| m.version < 1)
            || !(2..=32).contains(&self.audience.len())
            || self.audience.iter().any(|id| !valid_id(id))
            || self.audience.windows(2).any(|p| p[0] == p[1])
            || !self.audience.iter().any(|id| id == author)
            || !self.audience.contains(&self.reviewer)
            || self.dependencies.len() > 8
            || self.dependencies.windows(2).any(|p| p[0] == p[1])
            || self.dependencies.iter().any(|p| p.source_id == "library")
            || !text(&self.name, 80)
            || self.name.contains(['\n', '\t', '\r'])
            || !text(&self.body, 16384)
            || !text(&self.verification, 1024)
            || !text(&self.counterexample, 1024)
        {
            return Err(Error::Invalid);
        }
        if let Some(v) = &self.base_version {
            number(v)?;
        }
        if self.reviewer == author {
            return Err(Error::Forbidden);
        }
        match self.kind.as_str() {
            "skill" if self.safe_package() => Ok(()),
            "method" | "counterexample" | "summary"
                if self.trigger.is_empty()
                    && !self.allow_bind
                    && !self.allow_install
                    && self.resources.is_empty() =>
            {
                Ok(())
            }
            _ => Err(Error::Invalid),
        }
    }

    fn safe_package(&self) -> bool {
        // Imported catalog ACLs allow reading, not exporting a derivative.
        (!self.allow_install || (self.allow_bind && self.dependencies.is_empty()))
            && text(&self.trigger, 160)
            && !self.trigger.contains('\n')
            && prose(&self.name)
            && prose(&self.trigger)
            && prose(&self.body)
            && self.resources.len() <= 8
            && !self.resources.windows(2).any(|p| p[0].path == p[1].path)
            && self
                .resources
                .iter()
                .all(|r| safe_path(&r.path) && text(&r.body, 4096) && prose(&r.body))
    }

    // Positive projection: memory linkage and author-only concurrency fields
    // do not enter the packet even when new private inputs are introduced.
    pub(super) fn candidate(&self) -> Value {
        json!({"kind":self.kind,"name":self.name,"trigger":self.trigger,"body":self.body,
               "verification":self.verification,"counterexample":self.counterexample,
               "resources":self.resources,"allow_bind":self.allow_bind,"allow_install":self.allow_install,
               "audience":self.audience,"reviewer":self.reviewer,"dependencies":self.dependencies})
    }

    pub(super) fn files(&self, expected: &str) -> Result<Vec<Value>> {
        if self.kind != "skill"
            || !self.allow_install
            || !self.safe_package()
            || sha256(&self.body) != expected
        {
            return Err(Error::Forbidden);
        }
        let mut files = vec![json!({"path":"SKILL.md","body":self.body,"sha256":expected})];
        files.extend(self.resources.iter().map(|r| {
            json!({
                "path":r.path,"body":r.body,"sha256":sha256(&r.body)
            })
        }));
        Ok(files)
    }

    fn file_hashes(&self) -> BTreeMap<&str, String> {
        let mut files = BTreeMap::new();
        if self.kind == "skill" {
            files.insert("SKILL.md", sha256(&self.body));
        }
        for r in &self.resources {
            files.insert(&r.path, sha256(&r.body));
        }
        files
    }
}

pub(super) fn diff(before: Value, after: Value) -> Result<Value> {
    let fields: Vec<_> = [
        "name",
        "trigger",
        "body",
        "verification",
        "counterexample",
        "resources",
        "allow_bind",
        "allow_install",
        "dependencies",
    ]
    .into_iter()
    .filter(|&key| before[key] != after[key])
    .collect();
    let mut added = Vec::new();
    let mut removed = Vec::new();
    for key in ["allow_bind", "allow_install"] {
        if before[key] != after[key] {
            if after[key].as_bool() == Some(true) {
                added.push(key);
            } else {
                removed.push(key);
            }
        }
    }
    let old: Draft = serde_json::from_value(before).map_err(|_| Error::Unavailable)?;
    let new: Draft = serde_json::from_value(after).map_err(|_| Error::Unavailable)?;
    let from = old.file_hashes();
    let to = new.file_hashes();
    let created: Vec<_> = to.keys().filter(|&&p| !from.contains_key(p)).collect();
    let deleted: Vec<_> = from.keys().filter(|&&p| !to.contains_key(p)).collect();
    let changed: Vec<_> = to
        .keys()
        .filter(|&&p| from.contains_key(p) && from[p] != to[p])
        .collect();
    Ok(
        json!({"changed":fields,"files_added":created,"files_removed":deleted,
              "files_changed":changed,"permissions_added":added,"permissions_removed":removed,
              "verification":new.verification,"counterexample":new.counterexample}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_portable_flat_prose_files() {
        assert!(safe_path("window_a-1.txt"));
        assert!(prose("检查窗口。\nCheck sample 2."));
        for name in [
            "",
            ".txt",
            "x.sh",
            "SKILL.md",
            "hook.sh.txt",
            "/x.txt",
            "../x.txt",
            "a\\x.txt",
            "C:x.txt",
            "nul.txt",
            "com1.txt",
            "x..txt",
            "note.TXT",
            "a\0.txt",
        ] {
            assert!(!safe_path(name));
        }
        for s in [
            "#!/bin/sh",
            "---\nhooks:",
            "```shell",
            "<script>",
            "$(cmd)",
            "bash run",
            "python3 x.py",
            "data:text/html",
            "eval(x)",
            "hello\u{202e}",
        ] {
            assert!(!prose(s));
        }
    }
}
