use ant_memory::{ControlledDirectory, verify_snapshot};
use ant_ports::{
    Adapter, Batch, BuildState, Capability, Citation, Error, MemoryBackend, ObjectStore,
    ObjectVersion, Original, ReadScope, Result,
};
use sha2::{Digest, Sha256};

use super::{PUBLISHER, samples::*};

fn batch_for(item: &Original) -> Batch {
    Batch {
        target: item.entry.citation.version.clone(),
        generation: 3,
        policy_rev: 7,
    }
}

fn key(pin: &Citation) -> ObjectVersion<'_> {
    ObjectVersion {
        object_id: &pin.asset_id,
        version: &pin.version.revision,
    }
}

fn publish(directory: &mut ControlledDirectory, items: Vec<Original>) -> Batch {
    let batch = batch_for(&items[0]);
    let writer = call(&batch.target.group_id, PUBLISHER);
    let manifest = items.iter().map(|i| i.entry.clone()).collect::<Vec<_>>();
    directory.stage(&writer, &batch, &manifest).unwrap();
    for item in items {
        let store = directory.object_writer(&batch);
        let key = key(&item.entry.citation);
        store.put(&writer, &key, item.text.as_bytes()).unwrap();
        store.verify(&writer, &key, &item.entry.sha256).unwrap();
        directory.put(&writer, &batch, item).unwrap();
    }
    directory.publish(&writer, &batch).unwrap();
    batch
}

fn read(
    directory: &ControlledDirectory,
    batch: &Batch,
    scope: ReadScope,
    pin: &Citation,
) -> Result<Vec<u8>> {
    directory
        .object_reader(batch, scope)
        .read(&scope.call, &key(pin))
}

#[test]
fn verified_bytes_and_directory_share_one_publication_and_withdrawal() {
    let mut directory = ControlledDirectory::with_objects(PUBLISHER);
    let writer = call(TEAM, PUBLISHER);
    let [_, _, skill, ..] = corpus();
    let batch = batch_for(&skill);
    let pin = skill.entry.citation.clone();
    let digest = skill.entry.sha256;
    let text = skill.text.clone();
    let key = key(&pin);
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[pin.clone()].into(),
    };
    directory
        .object_writer(&batch)
        .info()
        .require(&[
            Capability::PutObject,
            Capability::VerifyObject,
            Capability::ReadObject,
            Capability::DeleteObject,
            Capability::CheckDeleted,
            Capability::Cancel,
        ])
        .unwrap();
    directory
        .stage(&writer, &batch, std::slice::from_ref(&skill.entry))
        .unwrap();
    directory.put(&writer, &batch, skill).unwrap();
    assert_eq!(directory.publish(&writer, &batch), Err(Error::NotReady));
    let store = directory.object_writer(&batch);
    assert_eq!(store.verify(&writer, &key, &digest), Err(Error::NotReady));
    store.put(&writer, &key, text.as_bytes()).unwrap();
    assert_eq!(store.verify(&writer, &key, &[0; 32]), Err(Error::Integrity));
    assert_eq!(directory.status(&writer, &batch), Ok(BuildState::Staged));
    assert_eq!(directory.publish(&writer, &batch), Err(Error::NotReady));
    directory
        .object_writer(&batch)
        .verify(&writer, &key, &digest)
        .unwrap();
    assert_eq!(directory.status(&writer, &batch), Ok(BuildState::Ready));
    assert_eq!(read(&directory, &batch, scope, &pin), Err(Error::Denied));
    assert_eq!(directory.expand(&scope, &pin), Err(Error::Denied));

    directory.publish(&writer, &batch).unwrap();
    assert_eq!(
        read(&directory, &batch, scope, &pin).unwrap(),
        text.as_bytes()
    );
    assert_eq!(directory.expand(&scope, &pin).unwrap(), text);
    let store = directory.object_writer(&batch);
    assert_eq!(store.read(&scope.call, &key), Err(Error::Denied));
    assert_eq!(
        store.put(&writer, &key, b"replacement"),
        Err(Error::StaleBatch)
    );
    assert_eq!(store.delete(&writer, &key), Err(Error::Denied));
    directory.withdraw(&writer, &pin).unwrap();
    assert_eq!(read(&directory, &batch, scope, &pin), Err(Error::Denied));
    assert_eq!(directory.expand(&scope, &pin), Err(Error::Denied));
    assert_eq!(directory.cleanup(&writer, &pin), Err(Error::NotReady));
    let store = directory.object_writer(&batch);
    assert_eq!(store.is_deleted(&writer, &key), Ok(false));
    store.delete(&writer, &key).unwrap();
    assert_eq!(store.is_deleted(&writer, &key), Ok(true));
    store.delete(&writer, &key).unwrap();
    directory.cleanup(&writer, &pin).unwrap();
    assert_eq!(read(&directory, &batch, scope, &pin), Err(Error::Denied));
}

#[test]
fn only_the_writer_can_fill_once_and_only_inside_the_exact_manifest() {
    let mut directory = ControlledDirectory::with_objects(PUBLISHER);
    let writer = call(TEAM, PUBLISHER);
    let [method, ..] = corpus();
    let batch = batch_for(&method);
    let pin = method.entry.citation.clone();
    let key = key(&pin);
    let bytes = method.text.as_bytes();
    let manifest = std::slice::from_ref(&method.entry);
    assert_eq!(
        directory.object_writer(&batch).put(&writer, &key, bytes),
        Err(Error::Denied)
    );
    directory.stage(&writer, &batch, manifest).unwrap();
    let store = directory.object_writer(&batch);
    for other in [call(TEAM, A), call(LAB, PUBLISHER)] {
        assert_eq!(store.put(&other, &key, bytes), Err(Error::Denied));
        assert_eq!(
            store.verify(&other, &key, &method.entry.sha256),
            Err(Error::Denied)
        );
        assert_eq!(store.delete(&other, &key), Err(Error::Denied));
        assert_eq!(store.is_deleted(&other, &key), Err(Error::Denied));
    }
    for other in [
        ObjectVersion {
            object_id: "unlisted",
            ..key
        },
        ObjectVersion {
            version: "rev-b",
            ..key
        },
    ] {
        assert_eq!(store.put(&writer, &other, bytes), Err(Error::Denied));
        assert_eq!(store.is_deleted(&writer, &other), Err(Error::Denied));
    }
    let oversized = vec![0; store.info().max_bytes_per_item + 1];
    assert_eq!(
        store.put(&writer, &key, &oversized),
        Err(Error::LimitExceeded)
    );
    assert_eq!(store.put(&writer, &key, b"bad"), Err(Error::Integrity));
    store.put(&writer, &key, bytes).unwrap();
    assert_eq!(store.put(&writer, &key, bytes), Err(Error::StaleBatch));
    store.verify(&writer, &key, &method.entry.sha256).unwrap();
    let next = Batch {
        generation: 4,
        ..batch.clone()
    };
    assert_eq!(
        directory.stage(&writer, &next, manifest),
        Err(Error::StaleBatch)
    );
    directory.put(&writer, &batch, method).unwrap();
    let [duplicate, ..] = corpus();
    assert_eq!(
        directory.put(&writer, &batch, duplicate),
        Err(Error::StaleBatch)
    );
    let store = directory.object_writer(&batch);
    store.delete(&writer, &key).unwrap();
    assert_eq!(store.is_deleted(&writer, &key), Ok(true));
    assert_eq!(store.put(&writer, &key, b"new"), Err(Error::StaleBatch));
    assert_eq!(directory.publish(&writer, &batch), Err(Error::NotReady));
}

#[test]
fn a_real_audience_and_a_current_exact_grant_are_both_required() {
    let mut directory = ControlledDirectory::with_objects(PUBLISHER);
    let [method, _, skill, ..] = corpus();
    let pin = skill.entry.citation.clone();
    let other = method.entry.citation.clone();
    let batch = publish(&mut directory, vec![method, skill]);
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[pin.clone()].into(),
    };
    let reader = directory.object_reader(&batch, scope);
    assert!(reader.read(&scope.call, &key(&pin)).is_ok());
    assert_eq!(reader.read(&call(TEAM, A), &key(&pin)), Err(Error::Denied));
    assert_eq!(reader.read(&scope.call, &key(&other)), Err(Error::Denied));
    assert_eq!(
        reader.delete(&call(TEAM, PUBLISHER), &key(&pin)),
        Err(Error::Denied)
    );
    let mut wrong_source = pin.clone();
    wrong_source.version.source_id = "other".into();
    let mut wrong_version = pin.clone();
    wrong_version.version.revision = "rev-b".into();
    let stale = [wrong_source, wrong_version].into();
    let empty = Default::default();
    for denied in [
        ReadScope {
            call: call(TEAM, C),
            ..scope
        },
        ReadScope {
            call: call(LAB, B),
            ..scope
        },
        ReadScope {
            allowed: &stale,
            ..scope
        },
        ReadScope {
            allowed: &empty,
            ..scope
        },
    ] {
        assert!(directory.search(&denied, "").unwrap().is_empty());
        assert_eq!(directory.expand(&denied, &pin), Err(Error::Denied));
        assert_eq!(read(&directory, &batch, denied, &pin), Err(Error::Denied));
    }
    for stale in [
        Batch {
            policy_rev: 8,
            ..batch.clone()
        },
        Batch {
            generation: 4,
            ..batch.clone()
        },
    ] {
        assert_eq!(read(&directory, &stale, scope, &pin), Err(Error::Denied));
    }
    let oversized = (0..=directory.info().max_items)
        .map(|i| Citation {
            asset_id: format!("id-{i}"),
            ..pin.clone()
        })
        .collect();
    let excessive = ReadScope {
        allowed: &oversized,
        ..scope
    };
    assert_eq!(
        directory.expand(&excessive, &pin),
        Err(Error::LimitExceeded)
    );
    assert_eq!(
        read(&directory, &batch, excessive, &pin),
        Err(Error::LimitExceeded)
    );
}

#[test]
fn identical_object_keys_in_two_groups_never_alias_even_for_one_subject() {
    let mut directory = ControlledDirectory::with_objects(PUBLISHER);
    let [method, _, _, lab, _] = corpus();
    let pin = method.entry.citation.clone();
    let lab_pin = lab.entry.citation.clone();
    let allowed = [pin.clone(), lab_pin.clone()].into();
    let team_scope = ReadScope {
        call: call(TEAM, A),
        allowed: &allowed,
    };
    let lab_scope = ReadScope {
        call: call(LAB, A),
        allowed: &allowed,
    };
    let team_text = method.text.clone();
    let lab_text = lab.text.clone();
    let first = publish(&mut directory, vec![method]);
    let second = publish(&mut directory, vec![lab]);
    assert_eq!(
        read(&directory, &first, team_scope, &pin).unwrap(),
        team_text.as_bytes()
    );
    assert_eq!(
        read(&directory, &second, lab_scope, &lab_pin).unwrap(),
        lab_text.as_bytes()
    );
    assert_eq!(
        read(&directory, &first, lab_scope, &pin),
        Err(Error::Denied)
    );
    assert_eq!(
        read(&directory, &second, team_scope, &lab_pin),
        Err(Error::Denied)
    );

    let writer = call(TEAM, PUBLISHER);
    let mut deletion = first.clone();
    deletion.generation += 1;
    deletion.target.revision = "deleted".into();
    directory.stage(&writer, &deletion, &[]).unwrap();
    directory.publish(&writer, &deletion).unwrap();
    assert_eq!(
        read(&directory, &first, team_scope, &pin),
        Err(Error::Denied)
    );
    assert_eq!(
        read(&directory, &second, lab_scope, &lab_pin).unwrap(),
        lab_text.as_bytes()
    );
}

#[test]
fn cancellation_and_deadlines_apply_to_the_call_and_the_borrowed_grant() {
    let mut directory = ControlledDirectory::with_objects(PUBLISHER);
    let [method, ..] = corpus();
    let batch = batch_for(&method);
    let pin = method.entry.citation.clone();
    let key = key(&pin);
    let writer = call(TEAM, PUBLISHER);
    directory
        .stage(&writer, &batch, std::slice::from_ref(&method.entry))
        .unwrap();
    let store = directory.object_writer(&batch);
    for (stopped, error) in interrupted(writer) {
        assert_eq!(
            store.put(&stopped, &key, method.text.as_bytes()),
            Err(error)
        );
        assert_eq!(store.delete(&stopped, &key), Err(error));
        assert_eq!(store.is_deleted(&stopped, &key), Err(error));
    }
    store.put(&writer, &key, method.text.as_bytes()).unwrap();
    for (stopped, error) in interrupted(writer) {
        assert_eq!(
            store.verify(&stopped, &key, &method.entry.sha256),
            Err(error)
        );
    }
    store.verify(&writer, &key, &method.entry.sha256).unwrap();
    directory.put(&writer, &batch, method).unwrap();
    directory.publish(&writer, &batch).unwrap();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[pin.clone()].into(),
    };
    for (stopped, error) in interrupted(scope.call) {
        let expired = ReadScope {
            call: stopped,
            ..scope
        };
        assert_eq!(
            directory.object_reader(&batch, scope).read(&stopped, &key),
            Err(error)
        );
        assert_eq!(
            directory
                .object_reader(&batch, expired)
                .read(&scope.call, &key),
            Err(error)
        );
    }
}

#[test]
fn worker_rechecks_each_body_after_partial_failure_and_after_success() {
    let [method, mut negative, ..] = corpus();
    let batch = batch_for(&method);
    negative.text.push('!');
    assert_eq!(
        verify_snapshot(batch.clone(), vec![method, negative]),
        Err(Error::Integrity)
    );
    let [method, negative, skill, ..] = corpus();
    verify_snapshot(batch.clone(), vec![method, negative, skill]).unwrap();
    let [mut method, ..] = corpus();
    method.entry.sha256[0] ^= 1;
    assert_eq!(
        verify_snapshot(batch.clone(), vec![method]),
        Err(Error::Integrity)
    );
    verify_snapshot(batch, vec![]).unwrap();
}

#[test]
fn invalid_manifest_or_batch_never_passes_even_for_an_empty_deletion() {
    let [mut method, mut negative, mut skill, lab, renamed] = corpus();
    let batch = batch_for(&method);
    let [mut foreign_source, ..] = corpus();
    foreign_source.entry.citation.version.source_id = "other".into();
    let [mut empty_text, ..] = corpus();
    empty_text.text.clear();
    empty_text.entry.sha256 = Sha256::digest(b"").into();
    method.entry.audience.clear();
    negative.entry.audience.insert(String::new());
    skill.entry.citation.asset_id = "../unlisted".into();
    for item in [
        method,
        negative,
        skill,
        lab,
        renamed,
        foreign_source,
        empty_text,
    ] {
        assert_eq!(
            verify_snapshot(batch.clone(), vec![item]),
            Err(Error::InvalidManifest)
        );
    }
    let [first, ..] = corpus();
    let [second, ..] = corpus();
    assert_eq!(
        verify_snapshot(batch.clone(), vec![first, second]),
        Err(Error::InvalidManifest)
    );
    for invalid in [
        Batch {
            generation: 0,
            ..batch.clone()
        },
        Batch {
            policy_rev: 0,
            ..batch.clone()
        },
    ] {
        assert_eq!(verify_snapshot(invalid, vec![]), Err(Error::StaleBatch));
    }
    let mut invalid = batch;
    invalid.target.revision.clear();
    assert_eq!(
        verify_snapshot(invalid, vec![]),
        Err(Error::InvalidManifest)
    );
}

#[test]
fn worker_enforces_item_audience_and_utf8_byte_limits() {
    let info = ControlledDirectory::with_objects(PUBLISHER).info();
    let [method, ..] = corpus();
    let batch = batch_for(&method);
    let numbered = |i: usize| {
        let mut entry = method.entry.clone();
        entry.citation.asset_id = format!("sample-{i}");
        Original {
            entry,
            text: method.text.clone(),
        }
    };
    let mut full: Vec<_> = (0..info.max_items).map(numbered).collect();
    full[0].text = "乙".repeat(info.max_bytes_per_item / 3) + "A";
    assert_eq!(full[0].text.len(), info.max_bytes_per_item);
    full[0].entry.sha256 = Sha256::digest(full[0].text.as_bytes()).into();
    verify_snapshot(batch.clone(), full).unwrap();
    let excess = (0..=info.max_items).map(numbered).collect();
    assert_eq!(
        verify_snapshot(batch.clone(), excess),
        Err(Error::LimitExceeded)
    );
    let mut big = numbered(0);
    big.text = "乙".repeat(info.max_bytes_per_item / 3 + 1);
    let mut broad = numbered(1);
    broad.entry.audience = (0..=info.max_items).map(|i| format!("agent-{i}")).collect();
    for item in [big, broad] {
        assert_eq!(
            verify_snapshot(batch.clone(), vec![item]),
            Err(Error::LimitExceeded)
        );
    }
}
