//! Local integrity gate for an already reconciled, approved worker input.

use std::collections::BTreeSet;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use ant_ports::{
    Adapter, Batch, BuildState, Call, Capability, Entry, Error, MemoryBackend, ObjectStore,
    ObjectVersion, Original, ReadScope, Result,
};

use super::{ControlledDirectory, SNIPPET_CHARS};

fn key(entry: &Entry) -> ObjectVersion<'_> {
    ObjectVersion {
        object_id: &entry.citation.asset_id,
        version: &entry.citation.version.revision,
    }
}

fn expect_denied<T>(result: Result<T>) -> Result<()> {
    match result {
        Err(Error::Denied) => Ok(()),
        Err(error) => Err(error),
        Ok(_) => Err(Error::Integrity),
    }
}

// Use one real audience member and exactly one approved pin per probe. A
// publisher identity or the union of all entries' audiences is not a grant.
fn probe(
    directory: &ControlledDirectory,
    batch: &Batch,
    writer: Call,
    entry: &Entry,
    published: bool,
) -> Result<()> {
    let allowed = BTreeSet::from([entry.citation.clone()]);
    let empty = BTreeSet::new();
    let subject = entry.audience.first().ok_or(Error::InvalidManifest)?;
    let scope = ReadScope {
        call: Call { subject, ..writer },
        allowed: &allowed,
    };
    let denied = if published {
        ReadScope {
            allowed: &empty,
            ..scope
        }
    } else {
        scope
    };
    if !directory.search(&denied, "")?.is_empty() {
        return Err(Error::Integrity);
    }
    expect_denied(directory.expand(&denied, &entry.citation))?;
    expect_denied(
        directory
            .object_reader(batch, denied)
            .read(&denied.call, &key(entry)),
    )?;
    if !published {
        return Ok(());
    }

    let hits = directory.search(&scope, "")?;
    let [hit] = hits.as_slice() else {
        return Err(Error::Integrity);
    };
    if hit.citation != entry.citation || hit.kind != entry.kind {
        return Err(Error::Integrity);
    }
    let original = directory.expand(&scope, &hit.citation)?;
    let bytes = directory
        .object_reader(batch, scope)
        .read(&scope.call, &key(entry))?;
    if original.as_bytes() != bytes.as_slice()
        || !hit.snippet.chars().eq(original.chars().take(SNIPPET_CHARS))
    {
        return Err(Error::Integrity);
    }
    Ok(())
}

/// Test one complete snapshot in a private directory, including an empty
/// deletion revision. The worker must supply authoritative entries (including
/// digests and effective subjects), not metadata chosen by an uploader.
///
/// No persistent pointer changes here. The caller must fence the SQL publish
/// against current approval, lease, policy, generation and previous revision.
/// All originals and object bytes are owned by this call, so even an early
/// error or deadline drops them without needing a still-valid cleanup grant.
pub fn verify_snapshot(batch: Batch, originals: Vec<Original>) -> Result<()> {
    let cancelled = AtomicBool::new(false);
    let writer = Call {
        group_id: &batch.target.group_id,
        subject: "memdb-index-verifier",
        deadline: Instant::now() + Duration::from_secs(30),
        cancelled: &cancelled,
    };
    let mut directory = ControlledDirectory::with_objects(writer.subject);
    let info = directory.info();
    info.require(&[
        Capability::Stage,
        Capability::CheckReady,
        Capability::Publish,
        Capability::ScopedSearch,
        Capability::ExpandVersion,
        Capability::Withdraw,
        Capability::Cleanup,
        Capability::Cancel,
    ])?;
    directory.object_writer(&batch).info().require(&[
        Capability::PutObject,
        Capability::VerifyObject,
        Capability::ReadObject,
        Capability::DeleteObject,
        Capability::CheckDeleted,
        Capability::Cancel,
    ])?;
    if originals.len() > info.max_items
        || originals
            .iter()
            .any(|o| o.text.len() > info.max_bytes_per_item)
    {
        return Err(Error::LimitExceeded);
    }
    let (manifest, texts): (Vec<_>, Vec<_>) = originals
        .into_iter()
        .map(|item| (item.entry, item.text))
        .unzip();
    directory.stage(&writer, &batch, &manifest)?;
    for (entry, text) in manifest.iter().zip(texts) {
        let objects = directory.object_writer(&batch);
        objects.put(&writer, &key(entry), text.as_bytes())?;
        objects.verify(&writer, &key(entry), &entry.sha256)?;
        directory.put(
            &writer,
            &batch,
            Original {
                entry: entry.clone(),
                text,
            },
        )?;
    }
    if directory.status(&writer, &batch)? != BuildState::Ready {
        return Err(Error::NotReady);
    }
    for entry in &manifest {
        probe(&directory, &batch, writer, entry, false)?;
    }
    directory.publish(&writer, &batch)?;
    if directory.status(&writer, &batch)? != BuildState::Published {
        return Err(Error::NotReady);
    }
    for entry in &manifest {
        probe(&directory, &batch, writer, entry, true)?;
    }
    for entry in &manifest {
        directory.withdraw(&writer, &entry.citation)?;
        probe(&directory, &batch, writer, entry, false)?;
        let objects = directory.object_writer(&batch);
        objects.delete(&writer, &key(entry))?;
        if !objects.is_deleted(&writer, &key(entry))? {
            return Err(Error::Integrity);
        }
        directory.cleanup(&writer, &entry.citation)?;
    }
    writer.check()
}
