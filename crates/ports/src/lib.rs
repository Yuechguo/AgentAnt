//! Internal ports. Calls and grants come from the application, never from a client.

#![forbid(unsafe_code)]

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

mod intranet;
mod knowledge;
mod optional;

pub use intranet::is_intranet_http_origin;
pub use knowledge::*;
pub use optional::*;

pub const INTERFACE_VERSION: u16 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capability {
    Preview,
    Authorize,
    ReadVersion,
    Changes,
    Tombstones,
    InPlaceSearch,
    Stage,
    CheckReady,
    Publish,
    ScopedSearch,
    ExpandVersion,
    Withdraw,
    Cleanup,
    ResolveIdentity,
    DiscoverWork,
    Send,
    Receive,
    Recover,
    Wake,
    Notify,
    PutObject,
    VerifyObject,
    ReadObject,
    DeleteObject,
    CheckDeleted,
    Complete,
    Stream,
    Cancel,
    Tools,
    Usage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    IncompatibleVersion {
        actual: u16,
    },
    Unsupported(Capability),
    Cancelled,
    DeadlineExceeded,
    /// Also used for missing or unpublished references. Do not disclose existence.
    Denied,
    InvalidManifest,
    Integrity,
    LimitExceeded,
    NotReady,
    StaleBatch,
    Unavailable,
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "adapter: {self:?}")
    }
}

impl std::error::Error for Error {}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Copy, Debug)]
pub struct AdapterInfo {
    pub interface_version: u16,
    pub capabilities: &'static [Capability],
    pub max_items: usize,
    pub max_bytes_per_item: usize,
}

impl AdapterInfo {
    /// Validate at assembly time; this does not grant permission to call the port.
    pub fn require(&self, required: &[Capability]) -> Result<()> {
        if self.interface_version != INTERFACE_VERSION {
            return Err(Error::IncompatibleVersion {
                actual: self.interface_version,
            });
        }
        for &capability in required {
            if !self.capabilities.contains(&capability) {
                return Err(Error::Unsupported(capability));
            }
        }
        Ok(())
    }
}

pub trait Adapter {
    fn info(&self) -> AdapterInfo;
}

/// A single group and an opaque effective identity, including its membership epoch.
/// Check before work, between items and before exposing results or changing state.
#[derive(Clone, Copy)]
pub struct Call<'a> {
    pub group_id: &'a str,
    pub subject: &'a str,
    pub deadline: Instant,
    pub cancelled: &'a AtomicBool,
}

impl Call<'_> {
    pub fn check(&self) -> Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(Error::Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(Error::DeadlineExceeded);
        }
        if self.group_id.is_empty() || self.subject.is_empty() {
            return Err(Error::Denied);
        }
        Ok(())
    }

    fn unsupported<T>(&self, capability: Capability) -> Result<T> {
        self.check()?;
        Err(Error::Unsupported(capability))
    }
}
