//! A grant is not an identity profile. Only this module reads/writes the
//! one-time secret, and its only consumer is a service-bound RuntimeClient.

use std::{
    env,
    fs::{self, File, OpenOptions},
    io::Write,
    os::unix::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

use ant_client::{
    Client, Error,
    runtime::{GrantInfo, RuntimeClient},
    valid_id,
};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::now;
use crate::{CliError, CliResult, workflow::json_input};

const UNSAFE: Error =
    Error::InvalidInput("expected an owned private directory and a new grant file, without links");

// The Linux store applies the same rules to already-existing --input files.
// For a new file and an executable we must inspect the parents before opening.
pub(super) fn checked_parent(path: &Path) -> CliResult<u32> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(UNSAFE.into());
    }
    let uid = fs::metadata("/proc/self")?.uid();
    for dir in path.parent().ok_or(UNSAFE)?.ancestors() {
        let m = fs::symlink_metadata(dir)?;
        if !m.is_dir()
            || (m.uid() != uid && m.uid() != 0)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return Err(UNSAFE.into());
        }
    }
    Ok(uid)
}

fn grant_dir(path: &Path) -> CliResult<&Path> {
    let uid = checked_parent(path)?;
    let dir = path.parent().ok_or(UNSAFE)?;
    let m = fs::symlink_metadata(dir)?;
    if m.uid() != uid || m.mode() & 0o7777 != 0o700 {
        return Err(UNSAFE.into());
    }
    Ok(dir)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Credential {
    origin: String,
    group_id: String,
    service_id: Uuid,
    grant_id: Uuid,
    expires_at: u64,
    pub max_calls: u16,
    token: String,
}

impl Credential {
    pub fn load(path: &Path, origin: &str, service: Uuid) -> CliResult<Self> {
        if path == Path::new("-") {
            return Err(UNSAFE.into());
        }
        let path = env::current_dir()?.join(path);
        grant_dir(&path)?;
        let grant: Self = json_input(&path)?;
        if grant.origin != origin
            || grant.service_id != service
            || !valid_id(&grant.group_id)
            || grant.expires_at <= now()?
            || !(1..=1000).contains(&grant.max_calls)
        {
            return Err(Error::Authentication.into());
        }
        Ok(grant)
    }

    pub async fn connect(self, client: &Client) -> ant_client::Result<RuntimeClient> {
        client
            .delegated_runtime(&self.group_id, self.service_id, &self.token)
            .await
    }
}

pub(super) struct Destination {
    path: PathBuf,
    temporary: PathBuf,
    file: File,
}

impl Drop for Destination {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.temporary);
    }
}

impl Destination {
    /// Preflight the destination before requesting a one-time credential.
    pub fn new(path: PathBuf) -> CliResult<Self> {
        if path == Path::new("-") {
            return Err(UNSAFE.into());
        }
        let path = env::current_dir()?.join(path);
        let dir = grant_dir(&path)?;
        if !matches!(fs::symlink_metadata(&path), Err(e) if e.kind() == std::io::ErrorKind::NotFound)
        {
            return Err(UNSAFE.into());
        }
        let temporary = dir.join(format!(".grant-{}.tmp", Uuid::new_v4()));
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temporary)?;
        let dest = Self {
            path,
            temporary,
            file,
        };
        dest.check()?;
        Ok(dest)
    }

    fn check(&self) -> CliResult<()> {
        let m = self.file.metadata()?;
        let p = fs::symlink_metadata(&self.temporary)?;
        if !p.is_file()
            || m.uid() != fs::metadata("/proc/self")?.uid()
            || m.nlink() != 1
            || m.mode() & 0o7777 != 0o600
            || (m.dev(), m.ino()) != (p.dev(), p.ino())
        {
            return Err(UNSAFE.into());
        }
        Ok(())
    }

    pub fn save(
        mut self,
        origin: &str,
        group: &str,
        info: &GrantInfo,
        token: &str,
    ) -> CliResult<()> {
        let grant = Credential {
            origin: origin.to_owned(),
            group_id: group.to_owned(),
            service_id: info.service_id,
            grant_id: info.grant_id,
            expires_at: info.expires_at,
            max_calls: info.max_calls,
            token: token.to_owned(),
        };
        let dir = grant_dir(&self.path).map_err(|_| CliError::Store)?;
        self.check().map_err(|_| CliError::Store)?;
        self.file
            .write_all(&serde_json::to_vec(&grant).map_err(|_| CliError::Store)?)?;
        self.file.sync_all()?;
        // No replace, including when another process won the race.
        fs::hard_link(&self.temporary, &self.path)?;
        fs::remove_file(&self.temporary)?;
        File::open(dir)?.sync_all()?;
        Ok(())
    }
}
