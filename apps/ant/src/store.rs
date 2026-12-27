//! Private Linux credential store. Only the canonical service origin contributes
//! to a filename; workspace, Owner, device, group and Agent are data, never paths.

use std::{
    env,
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

use ant_client::{Client, Error, Grant, Login, Session, SkillPackage};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{CliError, CliResult};

const MAX_STORE: u64 = 4 * 1024 * 1024;
const UNSAFE: Error = Error::InvalidInput(
    "expected a private, owned directory (0700) and regular files (0600), without links",
);

// Never forward io/serde errors: they can include paths or credential data.
impl From<io::Error> for CliError {
    fn from(_: io::Error) -> Self {
        Self::Store
    }
}

fn uid() -> io::Result<u32> {
    // The lab runs on Linux. Do not trust HOME's owner or a UID environment variable.
    Ok(fs::metadata("/proc/self")?.uid())
}

fn check_parents(path: &Path, uid: u32) -> CliResult<()> {
    if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
        return Err(UNSAFE.into());
    }
    for dir in path.ancestors().collect::<Vec<_>>().into_iter().rev() {
        let m = fs::symlink_metadata(dir)?;
        // Permit a sticky shared ancestor such as /tmp, never a symlink.
        if !m.is_dir()
            || (m.uid() != uid && m.uid() != 0)
            || (m.mode() & 0o022 != 0 && m.mode() & 0o1000 == 0)
        {
            return Err(UNSAFE.into());
        }
    }
    Ok(())
}

fn private(m: &Metadata, uid: u32) -> bool {
    m.is_file() && m.uid() == uid && m.mode() & 0o7777 == 0o600 && m.nlink() == 1
}

fn existing(path: &Path, uid: u32, writable: bool) -> CliResult<Option<File>> {
    let before = match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        result => result?,
    };
    if !private(&before, uid) {
        return Err(UNSAFE.into());
    }
    let file = OpenOptions::new().read(true).write(writable).open(path)?;
    let opened = file.metadata()?;
    if !private(&opened, uid) || (before.dev(), before.ino()) != (opened.dev(), opened.ino()) {
        return Err(UNSAFE.into());
    }
    Ok(Some(file))
}

fn create(path: &Path, uid: u32) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(path)?;
    if !private(&file.metadata()?, uid) {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    Ok(file)
}

fn private_input(path: &Path) -> CliResult<File> {
    let path = env::current_dir()?.join(path);
    let uid = uid()?;
    check_parents(path.parent().ok_or(UNSAFE)?, uid)?;
    existing(&path, uid, false)?.ok_or(UNSAFE.into())
}

pub fn input(path: &Path) -> CliResult<String> {
    const LIMIT: u64 = 256 * 1024;
    let invalid =
        Error::InvalidInput("expected a private UTF-8 file or piped stdin (maximum 256 KiB)");
    let mut text = String::new();
    let result = if path == Path::new("-") {
        if io::stdin().is_terminal() {
            return Err(invalid.into());
        }
        io::stdin().lock().take(LIMIT + 1).read_to_string(&mut text)
    } else {
        private_input(path)?
            .take(LIMIT + 1)
            .read_to_string(&mut text)
    };
    if result.is_err() || text.len() as u64 > LIMIT || text.contains('\0') {
        return Err(invalid.into());
    }
    Ok(text)
}

pub fn proof(path: &Path) -> CliResult<String> {
    let file = private_input(path)?;
    let mut text = String::new();
    file.take(259).read_to_string(&mut text)?;
    let text = text
        .strip_suffix("\r\n")
        .or_else(|| text.strip_suffix('\n'))
        .unwrap_or(&text);
    if text.is_empty() || text.len() > 256 || !text.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::InvalidInput("expected a single login proof").into());
    }
    Ok(text.to_owned())
}

// These private, persistable types must never be emitted as command output.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Saved<T> {
    pub metadata: T,
    pub token: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub login: Saved<Login>,
    pub sessions: Vec<Saved<Session>>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Data {
    origin: String,
    profiles: Vec<Profile>,
}

pub struct Store {
    uid: u32,
    dir: PathBuf,
    path: PathBuf,
    origin: String,
}

pub(super) fn user_home() -> CliResult<(PathBuf, u32)> {
    let uid = uid()?;
    let home = PathBuf::from(env::var_os("HOME").ok_or(Error::Authentication)?);
    check_parents(&home, uid)?;
    let m = fs::symlink_metadata(&home)?;
    if m.uid() != uid || m.mode() & 0o022 != 0 {
        return Err(UNSAFE.into());
    }
    Ok((home, uid))
}

impl Store {
    pub fn open(client: &Client, create_dir: bool) -> CliResult<Self> {
        let (home, uid) = user_home()?;
        let dir = home.join(".agentant");
        if create_dir
            && let Err(e) = DirBuilder::new().mode(0o700).create(&dir)
            && e.kind() != io::ErrorKind::AlreadyExists
        {
            return Err(e.into());
        }
        let origin = client.origin().to_owned();
        let path = dir.join(format!("{}.json", origin.replace('/', "_")));
        Ok(Self {
            uid,
            dir,
            path,
            origin,
        })
    }

    // Lock a stable inode, not the atomically replaced data file. Never keep the
    // lock across a network request (including a potentially long-lived watch).
    fn lock(&self) -> CliResult<File> {
        // Recheck the destination after a grant arrives, not just at preflight.
        let m = match fs::symlink_metadata(&self.dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::Authentication.into());
            }
            result => result?,
        };
        if !m.is_dir() || m.uid() != self.uid || m.mode() & 0o7777 != 0o700 {
            return Err(UNSAFE.into());
        }
        check_parents(&self.dir, self.uid)?;
        let path = self.dir.join(".lock");
        let lock = match create(&path, self.uid) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                existing(&path, self.uid, true)?.ok_or(UNSAFE)?
            }
            result => result?,
        };
        lock.lock()?;
        Ok(lock)
    }

    fn load(&self) -> CliResult<Vec<Profile>> {
        let Some(file) = existing(&self.path, self.uid, false)? else {
            return Ok(Vec::new());
        };
        let mut bytes = Vec::new();
        file.take(MAX_STORE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(CliError::Store);
        }
        let data: Data = serde_json::from_slice(&bytes).map_err(|_| CliError::Store)?;
        if data.origin != self.origin
            || data.profiles.iter().any(|p| {
                p.sessions
                    .iter()
                    .any(|s| s.metadata.device_id != p.login.metadata.device_id)
            })
        {
            return Err(CliError::Store);
        }
        Ok(data.profiles)
    }

    pub fn profiles(&self) -> CliResult<Vec<Profile>> {
        let _lock = self.lock()?;
        self.load()
    }

    // Hold the guard through the listen probe and bind, never through a wait.
    pub fn bell_socket(&self, session: Uuid) -> CliResult<(File, PathBuf)> {
        Ok((self.lock()?, self.dir.join(format!("bell-{session}.sock"))))
    }

    /// No target path, overwrite, symlink traversal or executable permissions.
    /// Downloads never go to an auto-loaded Skill directory or update a default.
    pub fn install(&self, session: Uuid, package: SkillPackage) -> CliResult<String> {
        let _lock = self.lock()?;
        let name = format!("read-only-{session}-{}", Uuid::new_v4());
        let dir = self.dir.join(&name);
        DirBuilder::new().mode(0o700).create(&dir)?;
        let result = (|| -> io::Result<()> {
            for (path, body) in package.files() {
                let mut file = create(&dir.join(path), self.uid)?;
                file.write_all(body.as_bytes())?;
                file.sync_all()?;
            }
            File::open(&dir)?.sync_all()?;
            File::open(&self.dir)?.sync_all()
        })();
        if result.is_err() {
            let _ = fs::remove_dir_all(&dir);
        }
        result?;
        Ok(name)
    }

    fn update(&self, change: impl FnOnce(&mut Vec<Profile>) -> CliResult<()>) -> CliResult<()> {
        let _lock = self.lock()?;
        // Re-read under the lock: another Agent may have received its response first.
        let mut profiles = self.load()?;
        change(&mut profiles)?;
        let bytes = serde_json::to_vec(&Data {
            origin: self.origin.clone(),
            profiles,
        })
        .map_err(|_| CliError::Store)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(CliError::Store);
        }
        let tmp = self.dir.join(format!(".{}.tmp", Uuid::new_v4()));
        let mut file = create(&tmp, self.uid)?;
        let result = file
            .write_all(&bytes)
            .and_then(|_| file.sync_all())
            .and_then(|_| fs::rename(&tmp, &self.path));
        if result.is_err() {
            let _ = fs::remove_file(tmp);
        }
        result?;
        File::open(&self.dir)?.sync_all()?;
        Ok(())
    }

    pub fn login(&self, grant: &Grant<Login>) -> CliResult<()> {
        let Some(token) = grant.token() else {
            return Ok(()); // metadata-only replay
        };
        self.update(|profiles| {
            if profiles
                .iter()
                .any(|p| p.login.metadata.login_id == grant.metadata.login_id)
            {
                return Err(CliError::Store);
            }
            profiles.push(Profile {
                login: Saved {
                    metadata: grant.metadata.clone(),
                    token: token.to_owned(),
                },
                sessions: Vec::new(),
            });
            Ok(())
        })
    }

    pub fn logout(&self, login: Uuid) -> CliResult<()> {
        self.update(|profiles| {
            profiles.retain(|p| p.login.metadata.login_id != login);
            Ok(())
        })
    }

    pub fn issue(&self, login: Uuid, grant: &Grant<Session>) -> CliResult<()> {
        let Some(token) = grant.token() else {
            return Ok(());
        };
        self.update(|profiles| {
            let account = profiles
                .iter_mut()
                .find(|p| p.login.metadata.login_id == login)
                .ok_or(CliError::Store)?;
            if account
                .sessions
                .iter()
                .any(|s| s.metadata.session_id == grant.metadata.session_id)
            {
                return Err(CliError::Store);
            }
            account.sessions.push(Saved {
                metadata: grant.metadata.clone(),
                token: token.to_owned(),
            });
            Ok(())
        })
    }

    pub fn revoke(&self, login: &Login, id: Uuid) -> CliResult<()> {
        self.update(|profiles| {
            for p in profiles {
                let info = &p.login.metadata;
                if info.workspace_id == login.workspace_id && info.owner_id == login.owner_id {
                    p.sessions.retain(|s| s.metadata.session_id != id);
                }
            }
            Ok(())
        })
    }
}
