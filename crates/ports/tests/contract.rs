use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use ant_ports::{AdapterInfo, Call, Capability, Error, INTERFACE_VERSION};

#[test]
fn startup_rejects_incompatible_versions_and_missing_capabilities() {
    let mut info = AdapterInfo {
        interface_version: INTERFACE_VERSION,
        capabilities: &[Capability::ReadVersion],
        max_items: 1,
        max_bytes_per_item: 1024,
    };
    assert_eq!(info.require(&[Capability::ReadVersion]), Ok(()));
    assert_eq!(
        info.require(&[Capability::ReadVersion, Capability::ScopedSearch]),
        Err(Error::Unsupported(Capability::ScopedSearch))
    );
    info.interface_version = 0;
    assert_eq!(
        info.require(&[]),
        Err(Error::IncompatibleVersion { actual: 0 })
    );
}

#[test]
fn call_requires_identity_and_observes_cancellation_after_creation() {
    let cancelled = AtomicBool::new(false);
    let call = Call {
        group_id: "pd-routing",
        subject: "cache-b",
        deadline: Instant::now() + Duration::from_secs(30),
        cancelled: &cancelled,
    };
    assert_eq!(call.check(), Ok(()));
    assert_eq!(
        Call {
            subject: "",
            ..call
        }
        .check(),
        Err(Error::Denied)
    );
    assert_eq!(
        Call {
            group_id: "",
            ..call
        }
        .check(),
        Err(Error::Denied)
    );
    cancelled.store(true, Ordering::Release);
    assert_eq!(call.check(), Err(Error::Cancelled));
}
