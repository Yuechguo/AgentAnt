//! Offline bootstrap. Only the three files embedded at build time can enter
//! a runtime's skill directory. Never install Library content here.

use std::{
    fs::{self, DirBuilder, OpenOptions, Permissions},
    io::{self, ErrorKind, Write},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::{Path, PathBuf},
};

use ant_client::Error;
use clap::{Args, ValueEnum};
use serde_json::json;
use uuid::Uuid;

use crate::{CliError, CliResult, emit, store};

const BIN: &str = ".local/bin/agentant";
const SKILLS: [(&str, &[u8]); 3] = [
    (
        "agentant-install",
        include_bytes!("../../../skills/agentant-install/SKILL.md"),
    ),
    (
        "agentant",
        include_bytes!("../../../skills/agentant/SKILL.md"),
    ),
    (
        "agentant-collaboration",
        include_bytes!("../../../skills/agentant-collaboration/SKILL.md"),
    ),
];

#[derive(Args)]
pub struct Install {
    /// Choose one user skill directory. Portable files require manual import.
    #[arg(long, value_enum)]
    runtime: Runtime,
}

#[derive(Clone, Copy, ValueEnum)]
enum Runtime {
    Cursor,
    Claude,
    Codex,
    Portable,
}

struct Target<'a> {
    name: &'static str,
    relative: PathBuf,
    bytes: &'a [u8],
    executable: bool,
}

impl Target<'_> {
    // Check all four destinations before publishing any files. A manually
    // edited skill (including extra files) is not an upgrade candidate.
    fn missing(&self, home: &Path, uid: u32) -> io::Result<bool> {
        let mut parent = home.to_owned();
        for part in self.relative.parent().unwrap() {
            parent.push(part);
            let m = match fs::symlink_metadata(&parent) {
                Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
                result => result?,
            };
            if !m.is_dir() || m.uid() != uid || m.mode() & 0o022 != 0 {
                return Err(ErrorKind::AlreadyExists.into());
            }
        }
        if !self.executable {
            for entry in fs::read_dir(&parent)? {
                if entry?.file_name() != "SKILL.md" {
                    return Err(ErrorKind::AlreadyExists.into());
                }
            }
        }
        let path = home.join(&self.relative);
        let m = match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(true),
            result => result?,
        };
        let valid_mode = if self.executable {
            m.mode() & 0o100 != 0
        } else {
            m.mode() & 0o111 == 0
        };
        if !m.is_file()
            || m.uid() != uid
            || m.nlink() != 1
            || m.mode() & 0o7022 != 0
            || !valid_mode
            || m.len() != self.bytes.len() as u64
            || fs::read(path)? != self.bytes
        {
            return Err(ErrorKind::AlreadyExists.into());
        }
        Ok(false)
    }

    fn publish(&self, home: &Path) -> io::Result<()> {
        let path = home.join(&self.relative);
        let parent = path.parent().unwrap();
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
        let tmp = parent.join(format!(".agentant-{}.tmp", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        let result = (|| {
            file.write_all(self.bytes)?;
            file.set_permissions(Permissions::from_mode(if self.executable {
                0o700
            } else {
                0o600
            }))?;
            file.sync_all()?;
            drop(file);
            // Atomic no-replace, even if a second installer won the race.
            fs::hard_link(&tmp, path)
        })();
        result.and(fs::remove_file(tmp))
    }
}

impl Install {
    pub fn run(self) -> CliResult<u8> {
        let (home, uid) = store::user_home().map_err(|_| {
            Error::InvalidInput("install needs an owned, non-writable-by-others HOME without links")
        })?;
        if uid == 0 {
            return Err(Error::InvalidInput("install as a regular user, without sudo").into());
        }
        let root = match self.runtime {
            Runtime::Cursor => ".cursor/skills",
            Runtime::Claude => ".claude/skills",
            Runtime::Codex => ".agents/skills",
            Runtime::Portable => ".local/share/agentant/skills",
        };
        // Read the running Linux image, never argv[0] or a PATH lookup.
        let image = fs::read("/proc/self/exe").map_err(|e| CliError::Install(BIN, e.kind()))?;
        let binary = Target {
            name: BIN,
            relative: BIN.into(),
            bytes: &image,
            executable: true,
        };
        let skills = SKILLS.map(|(name, bytes)| Target {
            name,
            relative: Path::new(root).join(name).join("SKILL.md"),
            bytes,
            executable: false,
        });
        let mut pending = Vec::new();
        for target in std::iter::once(binary).chain(skills) {
            if target
                .missing(&home, uid)
                .map_err(|e| CliError::Install(target.name, e.kind()))?
            {
                pending.push(target);
            }
        }
        for target in &pending {
            target
                .publish(&home)
                .map_err(|e| CliError::Install(target.name, e.kind()))?;
        }
        Ok(emit(&json!({
            "status": if pending.is_empty() { "already_installed" } else { "installed" },
            "version": env!("CARGO_PKG_VERSION"),
            "binary": format!("~/{BIN}"),
            "skill_root": format!("~/{root}"),
            "skills": SKILLS.map(|(name, _)| name),
            "files_written": pending.len()
        })))
    }
}
