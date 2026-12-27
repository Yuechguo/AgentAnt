//! Linux only. An explicitly trusted local executable is not a sandbox.
//! Execute the pinned open inode, never a path or argv from the workflow.

use std::{
    fs::{self, File, Metadata},
    io::{self, Read},
    os::{fd::AsRawFd, unix::fs::MetadataExt},
    path::Path,
    process::{self, Stdio},
    time::Duration,
};

use ant_client::Error;
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::Command,
    time::{Instant, timeout, timeout_at},
};

use super::{handler::Answer, private::checked_parent};
use crate::CliResult;

const MAX_IMAGE: u64 = 16 * 1024 * 1024;
const MAX_STDIO: usize = 64 * 1024;
const INVALID: Error =
    Error::InvalidInput("expected an absolute private executable with the approved SHA-256 digest");

pub(super) struct Executable {
    image: File,
    stamp: (i64, i64, u64),
    timeout: Duration,
}

fn stamp(m: &Metadata) -> (i64, i64, u64) {
    (m.ctime(), m.ctime_nsec(), m.len())
}

impl Executable {
    pub fn open(path: &Path, digest: String, timeout_ms: u64) -> CliResult<Self> {
        let uid = checked_parent(path)?;
        let before = fs::symlink_metadata(path).map_err(|_| INVALID)?;
        if !before.is_file()
            || before.uid() != uid
            || before.nlink() != 1
            || !matches!(before.mode() & 0o7777, 0o500 | 0o700)
            || !(1..=MAX_IMAGE).contains(&before.len())
        {
            return Err(INVALID.into());
        }
        let image = File::open(path).map_err(|_| INVALID)?;
        let m = image.metadata()?;
        if (before.dev(), before.ino(), stamp(&before)) != (m.dev(), m.ino(), stamp(&m)) {
            return Err(INVALID.into());
        }
        let mut bytes = Vec::new();
        (&image).take(MAX_IMAGE + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 != m.len()
            || !(bytes.starts_with(b"\x7fELF") || bytes.starts_with(b"#!/usr/bin/python3\n"))
            || format!("{:x}", Sha256::digest(bytes)) != digest
        {
            return Err(INVALID.into());
        }
        Ok(Self {
            image,
            stamp: stamp(&m),
            timeout: Duration::from_millis(timeout_ms),
        })
    }

    pub async fn invoke(
        &self,
        input: &Map<String, Value>,
        until: Instant,
    ) -> ant_client::Result<Answer> {
        let mut data = serde_json::to_vec(input).map_err(|_| INVALID)?;
        data.push(b'\n');
        let m = self.image.metadata().map_err(|_| INVALID)?;
        if data.len() > MAX_STDIO || stamp(&m) != self.stamp || m.nlink() != 1 {
            return Err(INVALID);
        }
        let deadline = until.min(Instant::now() + self.timeout);
        if Instant::now() >= deadline {
            return Err(Error::Timeout);
        }
        // Keep the descriptor in the parent (CLOEXEC), including for shebang
        // programs whose interpreter opens the script after exec.
        let program = format!("/proc/{}/fd/{}", process::id(), self.image.as_raw_fd());
        let mut child = Command::new(program)
            .env_clear()
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0)
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| Error::OutcomeUnknown)?;
        let group = ProcessGroup(child.id().ok_or(Error::OutcomeUnknown)?);
        let mut stdin = child.stdin.take().ok_or(Error::OutcomeUnknown)?;
        let stdout = child.stdout.take().ok_or(Error::OutcomeUnknown)?;
        let exchange = async {
            // Drain concurrently, so neither a full stdin nor a full stdout
            // pipe can bypass the timeout or turn into unbounded buffering.
            let write = async move {
                stdin.write_all(&data).await?;
                stdin.shutdown().await
            };
            let read = async move {
                let mut bytes = Vec::new();
                stdout
                    .take(MAX_STDIO as u64 + 1)
                    .read_to_end(&mut bytes)
                    .await?;
                if bytes.len() > MAX_STDIO {
                    return Err(io::Error::from(io::ErrorKind::InvalidData));
                }
                Ok(bytes)
            };
            let ((), bytes) = tokio::try_join!(write, read)?;
            let status = child.wait().await?;
            Ok::<_, io::Error>((status, bytes))
        };
        let result = timeout_at(deadline, exchange).await;
        drop(group);
        if child.id().is_some() {
            let _ = timeout(Duration::from_secs(1), child.kill()).await;
        }
        match result {
            Ok(Ok((status, bytes))) if status.success() => {
                serde_json::from_slice(&bytes).map_err(|_| Error::OutcomeUnknown)
            }
            _ => Err(Error::OutcomeUnknown),
        }
    }
}

// Tokio kills/reaps the direct child. Also terminate descendants that could
// keep a pipe open after the leader exits, including on future cancellation.
struct ProcessGroup(u32);

impl Drop for ProcessGroup {
    fn drop(&mut self) {
        unsafe extern "C" {
            fn killpg(group: i32, signal: i32) -> i32;
        }
        if let Ok(group) = i32::try_from(self.0)
            && group > 1
        {
            // SAFETY: process_group(0) created a dedicated group with this
            // spawned child's positive PID. The Linux call takes no pointers.
            unsafe {
                killpg(group, 9);
            }
        }
    }
}
