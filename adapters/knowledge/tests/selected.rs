use std::{fs, path::PathBuf};

use ant_knowledge::{PinnedDocument, SelectedSource};
use ant_ports::{Adapter, Capability, Error, KnowledgeSource, ReadScope};

#[path = "../../../tests/contracts/knowledge_source.rs"]
mod contract;
#[path = "../../../tests/contracts/adapter_samples.rs"]
mod samples;

use samples::*;

struct Fixture(PathBuf);

impl PinnedDocument for Fixture {
    fn load(&self) -> ant_ports::Result<String> {
        fs::read_to_string(&self.0).map_err(|_| Error::Unavailable)
    }

    fn locator(&self) -> &str {
        self.0.to_str().unwrap()
    }
}

fn source() -> (SampleDir, SelectedSource<Fixture>) {
    let root = SampleDir::new();
    let index = root
        .files()
        .into_iter()
        .map(|(entry, path)| (entry, Fixture(root.path().join(path))));
    let source = SelectedSource::new(index).unwrap();
    (root, source)
}

#[test]
fn reference_needs_live_authorized_bytes_and_never_falls_back_to_a_cache() {
    let (root, source) = source();
    let [method, _, skill, ..] = corpus();
    let scope = ReadScope {
        call: call(TEAM, A),
        allowed: &[method.entry.citation.clone(), skill.entry.citation].into(),
    };
    source.info().require(&[Capability::InPlaceSearch]).unwrap();
    assert_eq!(
        source.info().require(&[Capability::Publish]),
        Err(Error::Unsupported(Capability::Publish))
    );
    fs::remove_file(root.path().join("SKILL.md")).unwrap();
    assert!(source.search(&scope, "SYNTHETIC").unwrap().is_empty());
    let hits = source.search(&scope, "windows").unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].citation, method.entry.citation);
    fs::write(root.path().join("method.md"), "changed").unwrap();
    assert!(matches!(
        source.search(&scope, "windows"),
        Err(Error::Integrity)
    ));
    fs::remove_file(root.path().join("method.md")).unwrap();
    assert!(matches!(
        source.search(&scope, "windows"),
        Err(Error::Unavailable)
    ));
    assert_eq!(
        source.authorize(&scope, &method.entry.citation),
        Err(Error::Unavailable)
    );
    let empty = ReadScope {
        allowed: &Default::default(),
        ..scope
    };
    assert!(source.search(&empty, "windows").unwrap().is_empty());
}

#[test]
fn exact_comparison_tracks_renames_and_deletes_without_advancing_a_cursor() {
    let root = SampleDir::new();
    let [method, negative, _, _, renamed] = corpus().map(|o| o.entry.citation);
    let index = root
        .files()
        .into_iter()
        .filter(|(e, _)| e.citation.version.group_id == TEAM)
        .map(|(entry, path)| (entry, Fixture(root.path().join(path))));
    let source = SelectedSource::new(index)
        .unwrap()
        .comparing(method.version.clone(), renamed.version.clone())
        .unwrap();
    source
        .info()
        .require(&[Capability::Changes, Capability::Tombstones])
        .unwrap();
    let scope = ReadScope {
        call: call(TEAM, A),
        allowed: &[method, negative.clone(), renamed.clone()].into(),
    };
    for _ in 0..2 {
        let changes = source.changes(&scope, "rev-a").unwrap();
        assert_eq!(changes.len(), 1);
        assert_eq!(changes[0].citation, renamed);
        assert_eq!(
            source.tombstones(&scope, "rev-a").unwrap(),
            std::slice::from_ref(&negative)
        );
    }
    assert!(matches!(
        source.changes(&scope, "rev-b"),
        Err(Error::StaleBatch)
    ));
    let empty = ReadScope {
        allowed: &Default::default(),
        ..scope
    };
    assert!(source.tombstones(&empty, "rev-a").unwrap().is_empty());
    assert!(source.changes(&empty, "rev-a").unwrap().is_empty());
    for (call, error) in interrupted(scope.call) {
        let stopped = ReadScope { call, ..scope };
        assert!(matches!(source.search(&stopped, "windows"), Err(e) if e == error));
        assert!(matches!(source.changes(&stopped, "rev-a"), Err(e) if e == error));
        assert_eq!(source.tombstones(&stopped, "rev-a"), Err(error));
    }
}
