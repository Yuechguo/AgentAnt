//! The lab binaries never accept a general-purpose connection URL.
use sqlx::postgres::PgConnectOptions;
use std::path::{Path, PathBuf};

pub fn options(role: &str) -> Result<PgConnectOptions, &'static str> {
    let socket = std::env::var_os("ANTCOLONY_LAB_SOCKET")
        .and_then(|path| PathBuf::from(path).canonicalize().ok())
        .filter(|path| {
            path.parent() == Some(Path::new("/tmp"))
                && path
                    .file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with("ant-lab-"))
        })
        .ok_or("A disposable sandbox is required")?;
    Ok(PgConnectOptions::new_without_pgpass()
        .socket(&socket)
        .port(5432)
        .username(role)
        .database("antcolony_lab"))
}
