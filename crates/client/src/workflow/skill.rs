use std::collections::HashSet;

use reqwest::Method;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{Resource, Route};
use crate::{AssetRef, Client, Error, Result};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SkillPin {
    #[serde(deserialize_with = "crate::identity::id")]
    pub task_id: String,
    pub asset: AssetRef,
    pub digest: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    path: String,
    body: String,
    sha256: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Download {
    source_id: String,
    asset_id: String,
    version: String,
    task_id: String,
    digest: String,
    executable: bool,
    files: Vec<File>,
}

/// Only a validated, pinned package can reach the filesystem adapter.
pub struct SkillPackage(Vec<File>);

impl SkillPackage {
    pub fn files(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|f| (f.path.as_str(), f.body.as_str()))
    }
}

// Validate the portable, inert subset again at the download boundary. Never
// interpret a received name as a relative path, even for a reviewed version.
fn resource(path: &str) -> bool {
    let Some(stem) = path.strip_suffix(".txt") else {
        return false;
    };
    (1..=48).contains(&stem.len())
        && stem.as_bytes()[0].is_ascii_lowercase()
        && stem
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"_-".contains(&b))
        && !matches!(stem, "aux" | "con" | "prn" | "nul")
        && !["com", "lpt"].iter().any(|&p| {
            stem.strip_prefix(p)
                .is_some_and(|s| s.len() == 1 && s.as_bytes()[0].is_ascii_digit())
        })
}

fn prose(text: &str) -> bool {
    !text.trim().is_empty()
        && !text.contains("---")
        && !text.contains("::")
        && text
            .chars()
            .all(|c| c.is_alphanumeric() || " \n-_,.!?:()[]，。！？：、（）《》“”‘’；".contains(c))
        && text.lines().all(|line| {
            let first = line
                .trim_start_matches([' ', '-'])
                .split([' ', ':', '('])
                .next()
                .unwrap_or_default();
            !matches!(
                first.to_ascii_lowercase().as_str(),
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

impl SkillPin {
    fn matches(&self, metadata: &Value) -> bool {
        metadata["source_id"] == self.asset.source_id
            && metadata["asset_id"] == self.asset.asset_id
            && metadata["version"] == self.asset.version
            && metadata["digest"] == self.digest
    }

    fn verify(&self, data: Download) -> Result<SkillPackage> {
        if data.executable
            || data.source_id != self.asset.source_id
            || data.asset_id != self.asset.asset_id
            || data.version != self.asset.version
            || data.task_id != self.task_id
            || data.digest != self.digest
            || !(1..=9).contains(&data.files.len())
        {
            return Err(Error::Protocol);
        }
        let mut names = HashSet::new();
        for file in &data.files {
            let main = file.path == "SKILL.md";
            let max_bytes = if main { 16384 } else { 4096 };
            if !(main || resource(&file.path))
                || !names.insert(file.path.as_str())
                || file.body.len() > max_bytes
                || !prose(&file.body)
                || file.sha256 != format!("{:x}", Sha256::digest(file.body.as_bytes()))
                || main && file.sha256 != self.digest
            {
                return Err(Error::Protocol);
            }
        }
        if !names.contains("SKILL.md") {
            return Err(Error::Protocol);
        }
        Ok(SkillPackage(data.files))
    }
}

impl Client {
    /// Re-read the live task lock. This is a read, not permission to execute.
    pub async fn skill_package(
        &self,
        group: &str,
        agent: &str,
        key: &str,
        pin: &SkillPin,
        owner: &Client,
    ) -> Result<SkillPackage> {
        if pin.asset.source_id != "library"
            || pin.digest.len() != 64
            || !pin
                .digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(Error::InvalidInput(
                "expected a locked library Skill and its SHA-256",
            ));
        }
        let resource = Resource::Bindings(agent, Some(&pin.task_id));
        let locks = self.read(group, resource, None).await?;
        if !locks["skills"]
            .as_array()
            .is_some_and(|skills| skills.iter().any(|s| pin.matches(s)))
        {
            return Err(Error::SkillLockRequired);
        }
        let route = Route::new(
            "library",
            Method::POST,
            vec!["agents", agent, "bindings", "install"],
        )
        .owner();
        let (client, req) = self.prepare(group, route, Some(key), Some(owner)).await?;
        let body = client.read_object(req.json(pin)).await?;
        pin.verify(serde_json::from_value(body).map_err(|_| Error::Protocol)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn refuses_untrusted_package_or_resource_names() {
        let digest = format!("{:x}", Sha256::digest(b"read only"));
        let asset = json!({"source_id":"library","asset_id":"a","version":"1"});
        let pin: SkillPin =
            serde_json::from_value(json!({"task_id":"t","asset":asset,"digest":digest})).unwrap();
        let main = json!({"path":"SKILL.md","body":"read only","sha256":digest});
        let mut data = json!({"source_id":"library","asset_id":"a","version":"1","task_id":"t",
            "digest":digest,"executable":false,"files":[main,main]});
        for path in [
            "SKILL.md",
            "../tmp.txt",
            "dir/file.txt",
            "file.sh",
            ".txt",
            "-v.txt",
            "nul.txt",
            "lpt0.txt",
            "_x.txt",
            "7.txt",
        ] {
            data["files"][1]["path"] = json!(path);
            assert!(
                pin.verify(serde_json::from_value(data.clone()).unwrap())
                    .is_err()
            );
        }
        data["files"][1]["path"] = json!("guide.txt");
        assert!(
            pin.verify(serde_json::from_value(data.clone()).unwrap())
                .is_ok()
        );
        data["files"][1]["body"] = json!("changed");
        assert!(pin.verify(serde_json::from_value(data).unwrap()).is_err());
        for text in [
            "",
            "  ",
            "allowed-tools: read",
            "bash script",
            "#!/bin/sh",
            "x\u{202e}",
        ] {
            assert!(!prose(text));
        }
    }
}
