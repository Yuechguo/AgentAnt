//! Keep signing keys out of the Owner/device file, including for older CLIs
//! that reject unknown profile fields. Reuse its permissions and atomic writes.

use std::os::unix::fs::FileTypeExt;

use ant_client::{PendingJoin, TemporaryIdentity};

use super::*;
use crate::identity::now;

pub fn group_key(path: Option<&Path>) -> CliResult<Zeroizing<String>> {
    let invalid = Error::InvalidInput("expected a single group-key in a private file or pipe");
    let mut secret = Zeroizing::new(String::new());
    let read = match path {
        Some(p) if p == Path::new("-") => return Err(invalid.into()),
        Some(p) => private_input(p)?.take(259).read_to_string(&mut secret),
        None => {
            // A redirected regular file must go through --group-key-file checks.
            let m = fs::metadata("/proc/self/fd/0")?;
            if !m.file_type().is_fifo() || m.uid() != uid()? || m.mode() & 0o077 != 0 {
                return Err(invalid.into());
            }
            io::stdin().lock().take(259).read_to_string(&mut secret)
        }
    };
    if read.is_err() {
        return Err(invalid.into());
    }
    if secret.ends_with('\n') {
        secret.pop();
        if secret.ends_with('\r') {
            secret.pop();
        }
    }
    if secret.is_empty() || secret.len() > 256 || !secret.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(invalid.into());
    }
    Ok(secret)
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Local {
    origin: String,
    pending: Vec<PendingJoin>,
    identities: Vec<TemporaryIdentity>,
}

pub struct TemporaryStore(Store);

impl TemporaryStore {
    pub fn open(client: &Client, create: bool) -> CliResult<Self> {
        if !client.supports_onboarding() {
            return Err(
                Error::InvalidInput("temporary Agents require a pinned intranet origin").into(),
            );
        }
        let mut store = Store::open(client, create)?;
        let id = Sha256::digest(store.origin.as_bytes());
        store.path = store.dir.join(format!("temporary-{id:x}.json"));
        Ok(Self(store))
    }

    fn load(&self) -> CliResult<(File, Local)> {
        let lock = self.0.lock()?;
        let mut data = self.0.read_json()?.unwrap_or_else(|| Local {
            origin: self.0.origin.clone(),
            pending: vec![],
            identities: vec![],
        });
        if data.origin != self.0.origin {
            return Err(CliError::Store);
        }
        let now = now()?;
        let before = data.pending.len() + data.identities.len();
        data.pending.retain(|j| j.expires_at > now);
        data.identities.retain(|i| i.participant.expires_at > now);
        let mut ids = HashSet::new();
        if data
            .identities
            .iter()
            .any(|i| !i.participant.valid() || !ids.insert(&i.participant.agent_id))
        {
            return Err(CliError::Store);
        }
        if before != data.pending.len() + data.identities.len() {
            self.0.save_json(&data)?;
        }
        Ok((lock, data))
    }

    pub fn select(&self, agent: &str) -> CliResult<Option<TemporaryIdentity>> {
        let (_lock, data) = self.load()?;
        Ok(data
            .identities
            .into_iter()
            .find(|i| i.participant.agent_id == agent))
    }

    pub fn options(&self, group: Option<&str>) -> CliResult<Vec<serde_json::Value>> {
        let (_lock, data) = self.load()?;
        Ok(data
            .identities
            .into_iter()
            .map(|i| i.participant)
            .filter(|p| group.is_none_or(|g| g == p.group_id))
            .map(|p| {
                serde_json::json!({"agent_id":p.agent_id, "group_id":p.group_id,
                "kind":"temporary", "expires_at":p.expires_at})
            })
            .collect())
    }

    // Serialize join attempts at this origin without holding .lock across I/O.
    pub fn pending(
        &self,
        group: &str,
        name: &str,
        description: &str,
    ) -> CliResult<(File, Option<PendingJoin>)> {
        let (_lock, data) = self.load()?;
        let guard = self.0.lock_file(&self.0.path.with_extension("join.lock"))?;
        guard
            .try_lock()
            .map_err(|_| Error::InvalidInput("another join is in progress"))?;
        let attempt = data
            .pending
            .into_iter()
            .find(|p| p.matches(group, name, description));
        Ok((guard, attempt))
    }

    pub fn begin(&self, attempt: &PendingJoin) -> CliResult<()> {
        let (_lock, mut data) = self.load()?;
        data.pending.push(attempt.clone());
        self.0.save_json(&data)
    }

    pub fn finish(
        &self,
        attempt: &PendingJoin,
        identity: Option<TemporaryIdentity>,
    ) -> CliResult<()> {
        let (_lock, mut data) = self.load()?;
        let index = data
            .pending
            .iter()
            .position(|p| p.request_id() == attempt.request_id())
            .ok_or(CliError::Store)?;
        data.pending.swap_remove(index);
        if let Some(identity) = identity {
            if data
                .identities
                .iter()
                .any(|i| i.participant.agent_id == identity.participant.agent_id)
            {
                return Err(CliError::Store);
            }
            data.identities.push(identity);
        }
        self.0.save_json(&data)
    }

    pub fn forget(&self, agent: &str) -> CliResult<()> {
        let (_lock, mut data) = self.load()?;
        data.identities.retain(|i| i.participant.agent_id != agent);
        self.0.save_json(&data)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{PermissionsExt, symlink};

    struct Scratch(PathBuf);

    impl Scratch {
        fn new() -> Self {
            let dir = env::temp_dir().join(format!("ant-join-{}", Uuid::new_v4()));
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn key_files_must_be_private_unlinked_and_single_line() {
        let home = Scratch::new();
        let file = home.0.join("key");
        let link = home.0.join("link");
        let read = || group_key(Some(&file));
        let mut fd = create(&file, uid().unwrap()).unwrap();
        fd.write_all(b"private-input\r\n").unwrap();
        assert_eq!(read().ok().unwrap().as_str(), "private-input");
        assert!(group_key(Some(Path::new("-"))).is_err());
        symlink(&file, &link).unwrap();
        assert!(group_key(Some(&link)).is_err());
        fs::remove_file(&link).unwrap();
        fs::hard_link(&file, &link).unwrap();
        assert!(read().is_err());
        fs::remove_file(&link).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
        assert!(read().is_err());
        fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
        for invalid in ["", "first\nnext\n", "has space", &"x".repeat(257)] {
            fs::write(&file, invalid).unwrap();
            assert!(read().is_err());
        }
    }

    #[test]
    fn join_guard_does_not_block_selection_and_store_rejects_other_origins_or_bearers() {
        let home = Scratch::new();
        let temp = TemporaryStore(Store {
            uid: uid().unwrap(),
            dir: home.0.clone(),
            path: home.0.join("private.json"),
            origin: "https://site.example/".into(),
            intranet_http: false,
        });
        let (guard, pending) = temp.pending("g", "a", "desc").ok().unwrap();
        assert!(pending.is_none());
        assert!(temp.pending("g", "a", "desc").is_err());
        assert!(matches!(temp.select("a"), Ok(None)));
        drop(guard);
        assert!(temp.pending("g", "a", "desc").is_ok());
        temp.forget("a").ok().unwrap();
        assert_eq!(temp.0.path.metadata().unwrap().mode() & 0o777, 0o600);
        let mut other =
            serde_json::json!({"origin":"https://other.example/","pending":[],"identities":[]});
        temp.0.save_json(&other).ok().unwrap();
        assert!(matches!(temp.select("a"), Err(CliError::Store)));
        other["origin"] = serde_json::json!(temp.0.origin);
        other["token"] = serde_json::json!("synthetic");
        temp.0.save_json(&other).ok().unwrap();
        assert!(matches!(temp.select("a"), Err(CliError::Store)));
    }
}
