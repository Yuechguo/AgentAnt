//! The lab binaries never accept a general-purpose connection URL.
use sqlx::postgres::PgConnectOptions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub fn options(role: &str) -> Result<PgConnectOptions, &'static str> {
    let socket = std::env::var_os("AGENTANT_LAB_SOCKET")
        .and_then(|path| PathBuf::from(path).canonicalize().ok())
        .filter(|path| {
            // Match tests/lab/sandbox.py, never an arbitrary caller-supplied TMPDIR.
            path.parent()
                .is_some_and(|p| p == Path::new("/tmp") || p == Path::new("/dev/shm"))
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("ant-lab-"))
                && path
                    .metadata()
                    .is_ok_and(|m| m.is_dir() && m.permissions().mode() & 0o777 == 0o700)
        })
        .ok_or("A disposable sandbox is required")?;
    Ok(PgConnectOptions::new_without_pgpass()
        .socket(&socket)
        .port(5432)
        .username(role)
        .database("agentant_lab"))
}
