use std::fs;

use ant_knowledge::ReadOnlyDirectory;
use ant_ports::{Adapter, Capability, Error, KnowledgeSource, ReadScope};

#[path = "../../../tests/contracts/knowledge_source.rs"]
mod contract;
#[path = "../../../tests/contracts/adapter_samples.rs"]
mod samples;

use samples::*;

fn source() -> (SampleDir, ReadOnlyDirectory) {
    let root = SampleDir::new();
    let source = ReadOnlyDirectory::new(root.path(), root.files()).unwrap();
    (root, source)
}

#[test]
fn unimplemented_source_operations_are_not_successful_empty_answers() {
    let (_root, source) = source();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &Default::default(),
    };
    for capability in [
        Capability::Changes,
        Capability::Tombstones,
        Capability::InPlaceSearch,
    ] {
        assert_eq!(
            source.info().require(&[capability]),
            Err(Error::Unsupported(capability))
        );
    }
    assert!(matches!(
        source.changes(&scope, "c1"),
        Err(Error::Unsupported(Capability::Changes))
    ));
    assert_eq!(
        source.tombstones(&scope, "c1"),
        Err(Error::Unsupported(Capability::Tombstones))
    );
    assert!(matches!(
        source.search(&scope, "q"),
        Err(Error::Unsupported(Capability::InPlaceSearch))
    ));
}

#[test]
fn disallow_traversal_duplicate_references_and_missing_audience() {
    let root = SampleDir::new();
    let [method, ..] = corpus();
    let mut entry = method.entry;
    for path in ["../outside.md", "/absolute.md", "nested/../escape.md"] {
        assert!(matches!(
            ReadOnlyDirectory::new(root.path(), [(entry.clone(), path.into())]),
            Err(Error::InvalidManifest)
        ));
    }
    let duplicate = [
        (entry.clone(), "old.md".into()),
        (entry.clone(), "new.md".into()),
    ];
    assert!(matches!(
        ReadOnlyDirectory::new(root.path(), duplicate),
        Err(Error::InvalidManifest)
    ));
    entry.audience.clear();
    assert!(matches!(
        ReadOnlyDirectory::new(root.path(), [(entry, "private.md".into())]),
        Err(Error::InvalidManifest)
    ));
}

#[test]
fn changed_oversized_or_missing_body_fails_closed() {
    let (root, source) = source();
    let [method, ..] = corpus();
    let id = method.entry.citation;
    let scope = ReadScope {
        call: call(TEAM, A),
        allowed: &[id.clone()].into(),
    };
    let path = root.path().join("method.md");
    fs::write(&path, "unexpected bytes").unwrap();
    assert!(matches!(source.read(&scope, &id), Err(Error::Integrity)));
    fs::write(&path, vec![0; source.info().max_bytes_per_item + 1]).unwrap();
    assert!(matches!(
        source.read(&scope, &id),
        Err(Error::LimitExceeded)
    ));
    fs::remove_file(&path).unwrap();
    assert!(matches!(source.read(&scope, &id), Err(Error::Unavailable)));
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink("unlisted.md", path).unwrap();
        assert!(matches!(
            source.read(&scope, &id),
            Err(Error::InvalidManifest)
        ));
    }
}
