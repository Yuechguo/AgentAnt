//! Private Linux credential store. Only the canonical origin names a credential
//! file; workspace, Owner, device, group and Agent are data, never paths.

use std::{
    collections::HashSet,
    env,
    fs::{self, DirBuilder, File, Metadata, OpenOptions},
    io::{self, IsTerminal, Read, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf},
};

use ant_client::{
    Client, DeviceSession, Enrollment, Error, Grant, Login, Session, SkillPackage, Zeroizing,
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{CliError, CliResult};

mod temporary;
pub use temporary::{TemporaryStore, group_key};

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

#[derive(Clone, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Pending {
    pub enrollment: Enrollment,
    pub device_code: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    origin: String,
    pub profiles: Vec<Profile>,
    // Neither a device code nor its eventual bearer can supply a login.
    // Old stores (and stores without browser approvals) retain their format.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending: Vec<Pending>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub devices: Vec<Saved<DeviceSession>>,
}

impl Data {
    fn validate(&self, store: &Store) -> CliResult<()> {
        let mut sessions = HashSet::new();
        let mut requests = HashSet::new();
        let mut codes = HashSet::new();
        let has_devices = !self.pending.is_empty() || !self.devices.is_empty();
        if self.origin != store.origin
            || (store.intranet_http && !self.profiles.is_empty())
            || (has_devices && !store.intranet_http && !self.origin.starts_with("https://"))
            || self.pending.iter().any(|p| {
                !p.enrollment.valid(&self.origin, &p.device_code)
                    || !requests.insert(&p.enrollment.user_code)
                    || !codes.insert(&p.device_code)
            })
            || self.devices.iter().any(|d| {
                !sessions.insert(d.metadata.session_id)
                    || !d.metadata.valid(&d.token)
                    || codes.contains(&d.token)
            })
            || self.profiles.iter().any(|p| {
                p.sessions.iter().any(|s| {
                    s.metadata.device_id != p.login.metadata.device_id
                        || sessions.contains(&s.metadata.session_id)
                })
            })
        {
            return Err(CliError::Store);
        }
        Ok(())
    }
}

pub struct Store {
    uid: u32,
    dir: PathBuf,
    path: PathBuf,
    origin: String,
    intranet_http: bool,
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
        // Even an explicitly pinned 127.0.0.1 intranet must not select a
        // legacy sandbox profile that happens to use the same port.
        let intranet_http = client.is_intranet_http();
        let prefix = if intranet_http { "intranet-" } else { "" };
        let path = dir.join(format!("{prefix}{}.json", origin.replace('/', "_")));
        Ok(Self {
            uid,
            dir,
            path,
            origin,
            intranet_http,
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
        let lock = self.lock_file(&self.dir.join(".lock"))?;
        lock.lock()?;
        Ok(lock)
    }

    fn lock_file(&self, path: &Path) -> CliResult<File> {
        match create(path, self.uid) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                existing(path, self.uid, true)?.ok_or(UNSAFE.into())
            }
            result => Ok(result?),
        }
    }

    fn load(&self) -> CliResult<Data> {
        let data = self.read_json()?.unwrap_or_else(|| Data {
            origin: self.origin.clone(),
            profiles: Vec::new(),
            pending: Vec::new(),
            devices: Vec::new(),
        });
        data.validate(self)?;
        Ok(data)
    }

    fn read_json<T: DeserializeOwned>(&self) -> CliResult<Option<T>> {
        let Some(file) = existing(&self.path, self.uid, false)? else {
            return Ok(None);
        };
        let mut bytes = Zeroizing::new(Vec::new());
        file.take(MAX_STORE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_STORE {
            return Err(CliError::Store);
        }
        serde_json::from_slice(&bytes)
            .map(Some)
            .map_err(|_| CliError::Store)
    }

    pub fn read(&self) -> CliResult<Data> {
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

    fn update(&self, change: impl FnOnce(&mut Data) -> CliResult<()>) -> CliResult<()> {
        let _lock = self.lock()?;
        // Re-read under the lock: another Agent may have received its response first.
        let mut data = self.load()?;
        change(&mut data)?;
        data.validate(self)?;
        self.save_json(&data)
    }

    fn save_json(&self, data: &impl Serialize) -> CliResult<()> {
        let bytes = Zeroizing::new(serde_json::to_vec(data).map_err(|_| CliError::Store)?);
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

    fn poll_path(&self, pending: &Pending) -> PathBuf {
        let id = Sha256::digest(format!("{}{}", self.origin, pending.enrollment.user_code));
        self.dir.join(format!(".poll-{id:x}.lock"))
    }

    // Redemption is one-shot. A second process receiving 410 must not erase
    // the first one's pending record before it can persist the grant. Hold
    // only this request's empty lock file during network I/O, never .lock.
    pub fn poll_guard(&self, pending: &Pending) -> CliResult<File> {
        let _lock = self.lock()?;
        if !self.load()?.pending.contains(pending) {
            return Err(Error::Authentication.into());
        }
        let file = self.lock_file(&self.poll_path(pending))?;
        file.try_lock().map_err(|_| {
            Error::InvalidInput("cannot lock this approval; check for another running onboard")
        })?;
        Ok(file)
    }

    pub fn begin(&self, pending: &Pending, now: u64) -> CliResult<()> {
        self.update(|data| {
            data.pending.retain(|p| {
                if p.enrollment.expires_at > now {
                    return true;
                }
                let path = self.poll_path(p);
                if let Ok(Some(file)) = existing(&path, self.uid, true) {
                    if file.try_lock().is_err() {
                        return true;
                    }
                    let _ = fs::remove_file(path);
                }
                false
            });
            data.pending.push(pending.clone());
            Ok(())
        })
    }

    // Consume only the exact record that was polled. Both secret removal and
    // session insertion commit in the same atomic replacement.
    pub fn finish(&self, pending: &Pending, grant: Option<&Grant<DeviceSession>>) -> CliResult<()> {
        self.update(|data| {
            let index = data
                .pending
                .iter()
                .position(|p| p == pending)
                .ok_or(CliError::Store)?;
            data.pending.swap_remove(index);
            let _ = fs::remove_file(self.poll_path(pending));
            if let Some(grant) = grant {
                data.devices.push(Saved {
                    metadata: grant.metadata.clone(),
                    token: grant.token().ok_or(CliError::Store)?.to_owned(),
                });
            }
            Ok(())
        })
    }

    pub fn disconnect(&self, session: Uuid) -> CliResult<()> {
        self.update(|data| {
            data.devices.retain(|d| d.metadata.session_id != session);
            Ok(())
        })
    }

    pub fn login(&self, grant: &Grant<Login>) -> CliResult<()> {
        let Some(token) = grant.token() else {
            return Ok(()); // metadata-only replay
        };
        self.update(|data| {
            let profiles = &mut data.profiles;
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
        self.update(|data| {
            data.profiles.retain(|p| p.login.metadata.login_id != login);
            Ok(())
        })
    }

    pub fn issue(&self, login: Uuid, grant: &Grant<Session>) -> CliResult<()> {
        let Some(token) = grant.token() else {
            return Ok(());
        };
        self.update(|data| {
            let account = data
                .profiles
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
        self.update(|data| {
            for p in &mut data.profiles {
                let info = &p.login.metadata;
                if info.workspace_id == login.workspace_id && info.owner_id == login.owner_id {
                    p.sessions.retain(|s| s.metadata.session_id != id);
                }
            }
            data.devices.retain(|d| {
                d.metadata.session_id != id
                    || d.metadata.workspace_id != login.workspace_id
                    || d.metadata.owner_id != login.owner_id
            });
            Ok(())
        })
    }
}
