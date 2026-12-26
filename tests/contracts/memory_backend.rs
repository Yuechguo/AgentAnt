//! Include from an adapter test with `samples`, `backend()` and `PUBLISHER`.

use ant_ports::{
    Adapter, Batch, BuildState, Capability, Error, Kind, MemoryBackend, Original, ReadScope,
};

use super::{PUBLISHER, backend, samples::*};

fn batch_for(item: &Original, generation: u64) -> Batch {
    Batch {
        target: item.entry.citation.version.clone(),
        generation,
        policy_rev: 1,
    }
}

fn publish(backend: &mut dyn MemoryBackend, items: Vec<Original>) {
    let batch = batch_for(&items[0], 1);
    let writer = call(&batch.target.group_id, PUBLISHER);
    let manifest = items
        .iter()
        .map(|item| item.entry.clone())
        .collect::<Vec<_>>();
    backend.stage(&writer, &batch, &manifest).unwrap();
    for item in items {
        backend.put(&writer, &batch, item).unwrap();
    }
    assert_eq!(backend.status(&writer, &batch), Ok(BuildState::Ready));
    backend.publish(&writer, &batch).unwrap();
}

#[test]
fn prefilter_by_group_audience_and_fixed_version_even_for_identical_ids() {
    let mut backend = backend();
    backend
        .info()
        .require(&[
            Capability::Stage,
            Capability::CheckReady,
            Capability::Publish,
            Capability::ScopedSearch,
            Capability::ExpandVersion,
            Capability::Withdraw,
            Capability::Cleanup,
            Capability::Cancel,
        ])
        .unwrap();
    let [method, negative, skill, lab, _] = corpus();
    publish(&mut backend, vec![method, negative, skill]);
    publish(&mut backend, vec![lab]);
    verify_reads(
        |scope| {
            Ok(backend
                .search(scope, "")?
                .into_iter()
                .map(|hit| hit.citation)
                .collect())
        },
        |scope, id| backend.expand(scope, id),
    );
}

#[test]
fn only_a_complete_approved_batch_can_be_activated() {
    let mut backend = backend();
    let writer = call(TEAM, PUBLISHER);
    let [method, negative, skill, lab, _] = corpus();
    let batch = batch_for(&method, 1);
    let id = method.entry.citation.clone();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[id.clone()].into(),
    };
    let approved = [method.entry.clone(), negative.entry.clone()];
    assert_eq!(
        backend.stage(&scope.call, &batch, &approved),
        Err(Error::Denied)
    );
    assert_eq!(
        backend.stage(&call(LAB, PUBLISHER), &batch, &approved),
        Err(Error::Denied)
    );
    assert_eq!(
        backend.stage(&writer, &batch, &[lab.entry]),
        Err(Error::InvalidManifest)
    );
    assert_eq!(
        backend.stage(&writer, &batch, &[approved[0].clone(), approved[0].clone()]),
        Err(Error::InvalidManifest)
    );
    backend.stage(&writer, &batch, &approved).unwrap();
    assert_eq!(
        backend.put(&writer, &batch, skill),
        Err(Error::InvalidManifest)
    );
    let mut widened = negative.entry.clone();
    widened.audience.insert("notes-a".into());
    let unexpected = Original {
        entry: widened,
        text: negative.text.clone(),
    };
    assert_eq!(
        backend.put(&writer, &batch, unexpected),
        Err(Error::InvalidManifest)
    );
    backend.put(&writer, &batch, method).unwrap();
    let corrupt = Original {
        entry: negative.entry.clone(),
        text: "corrupt".into(),
    };
    assert_eq!(backend.put(&writer, &batch, corrupt), Err(Error::Integrity));
    assert_eq!(backend.status(&writer, &batch), Ok(BuildState::Staged));
    assert_eq!(backend.publish(&writer, &batch), Err(Error::NotReady));
    assert!(backend.search(&scope, "Align").unwrap().is_empty());

    backend.put(&writer, &batch, negative).unwrap();
    assert_eq!(backend.status(&writer, &batch), Ok(BuildState::Ready));
    for (stopped, error) in interrupted(writer) {
        assert_eq!(backend.publish(&stopped, &batch), Err(error));
    }
    let changed_policy = Batch {
        policy_rev: 2,
        ..batch.clone()
    };
    assert_eq!(
        backend.publish(&writer, &changed_policy),
        Err(Error::StaleBatch)
    );
    assert_eq!(backend.expand(&scope, &id), Err(Error::Denied));
    backend.publish(&writer, &batch).unwrap();
    assert_eq!(backend.status(&writer, &batch), Ok(BuildState::Published));
    assert_eq!(backend.search(&scope, "Align").unwrap().len(), 1);
}

#[test]
fn rename_delete_and_late_completion_never_retarget_old_citations() {
    let mut backend = backend();
    let writer = call(TEAM, PUBLISHER);
    let [method, _, _, _, renamed] = corpus();
    let old = method.entry.citation.clone();
    let new = renamed.entry.citation.clone();
    let scope = ReadScope {
        call: call(TEAM, A),
        allowed: &[old.clone(), new.clone()].into(),
    };
    publish(&mut backend, vec![method]);

    let mut late = batch_for(&renamed, 2);
    late.target.revision = "late".into();
    backend.stage(&writer, &late, &[]).unwrap();
    let next = batch_for(&renamed, 3);
    backend
        .stage(&writer, &next, std::slice::from_ref(&renamed.entry))
        .unwrap();
    assert_eq!(backend.publish(&writer, &late), Err(Error::StaleBatch));
    assert_eq!(backend.publish(&writer, &next), Err(Error::NotReady));
    assert!(backend.expand(&scope, &old).is_ok());
    assert_eq!(backend.expand(&scope, &new), Err(Error::Denied));
    let expected = renamed.text.clone();
    backend.put(&writer, &next, renamed).unwrap();
    backend.publish(&writer, &next).unwrap();
    assert_eq!(backend.expand(&scope, &old), Err(Error::Denied));
    assert_eq!(backend.expand(&scope, &new), Ok(expected));
    assert_eq!(backend.publish(&writer, &late), Err(Error::StaleBatch));

    let mut deletion = Batch {
        generation: 4,
        ..next.clone()
    };
    deletion.target.revision = "rev-c".into();
    backend.stage(&writer, &deletion, &[]).unwrap();
    backend.publish(&writer, &deletion).unwrap();
    assert!(backend.search(&scope, "").unwrap().is_empty());
    assert_eq!(backend.expand(&scope, &new), Err(Error::Denied));
    let replay = Batch {
        generation: 5,
        ..next
    };
    assert_eq!(backend.stage(&writer, &replay, &[]), Err(Error::StaleBatch));
}

#[test]
fn withdrawn_staged_version_cannot_be_restored_by_a_new_generation() {
    let mut backend = backend();
    let writer = call(TEAM, PUBLISHER);
    let [method, ..] = corpus();
    let batch = batch_for(&method, 1);
    let approved = [method.entry.clone()];
    backend.stage(&writer, &batch, &approved).unwrap();
    backend.put(&writer, &batch, method).unwrap();
    backend.withdraw(&writer, &approved[0].citation).unwrap();
    assert_eq!(backend.publish(&writer, &batch), Err(Error::StaleBatch));
    let retry = Batch {
        generation: 2,
        ..batch
    };
    assert_eq!(
        backend.stage(&writer, &retry, &approved),
        Err(Error::StaleBatch)
    );
}

#[test]
fn withdrawal_fences_pending_work_and_denies_even_a_previously_returned_hit() {
    let mut backend = backend();
    let writer = call(TEAM, PUBLISHER);
    let [method, _, skill, _, _] = corpus();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[method.entry.citation.clone(), skill.entry.citation.clone()].into(),
    };
    publish(&mut backend, vec![method, skill]);
    let query = "SYNTHETIC-B-ONLY";
    let mut hits = backend.search(&scope, query).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = hits.pop().unwrap();
    assert_eq!(hit.kind, Kind::ReadOnlySkill);
    assert!(hit.snippet.contains(query));
    let id = &hit.citation;
    let other = ReadScope {
        call: call(TEAM, C),
        ..scope
    };
    assert!(backend.search(&other, query).unwrap().is_empty());
    assert_eq!(backend.expand(&other, id), Err(Error::Denied));
    let narrower = ReadScope {
        allowed: &Default::default(),
        ..scope
    };
    assert_eq!(backend.expand(&narrower, id), Err(Error::Denied));
    assert!(backend.expand(&scope, id).is_ok());

    let [_, _, mut replacement, _, _] = corpus();
    replacement.entry.citation.version.revision = "rev-b".into();
    let pending = batch_for(&replacement, 2);
    backend
        .stage(&writer, &pending, std::slice::from_ref(&replacement.entry))
        .unwrap();
    backend.put(&writer, &pending, replacement).unwrap();
    assert_eq!(backend.withdraw(&scope.call, id), Err(Error::Denied));
    assert_eq!(backend.cleanup(&writer, id), Err(Error::Denied));
    backend.withdraw(&writer, id).unwrap();
    assert_eq!(backend.publish(&writer, &pending), Err(Error::StaleBatch));
    assert!(backend.search(&scope, query).unwrap().is_empty());
    assert_eq!(backend.search(&scope, "").unwrap().len(), 1);
    assert_eq!(backend.expand(&scope, id), Err(Error::Denied));
    backend.cleanup(&writer, id).unwrap();
    assert_eq!(backend.expand(&scope, id), Err(Error::Denied));
}
