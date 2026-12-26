use ant_knowledge::ReadOnlyDirectory;
use ant_memory::ControlledDirectory;
use ant_ports::{Adapter, Batch, Capability, Error, KnowledgeSource, MemoryBackend, ReadScope};

#[path = "../../../tests/contracts/memory_backend.rs"]
mod contract;
#[path = "../../../tests/contracts/adapter_samples.rs"]
mod samples;
#[path = "contract/snapshot.rs"]
mod snapshot;

use samples::*;

const PUBLISHER: &str = "import-worker";

fn backend() -> ControlledDirectory {
    ControlledDirectory::new(PUBLISHER)
}

#[test]
fn empty_or_foreign_grants_bypass_even_query_processing() {
    let directory = backend();
    let [method, ..] = corpus();
    let allowed = [method.entry.citation].into();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &allowed,
    };
    let oversized = "X".repeat(directory.info().max_bytes_per_item + 1);
    assert!(matches!(
        directory.search(&scope, &oversized),
        Err(Error::LimitExceeded)
    ));
    let foreign = ReadScope {
        call: call(LAB, B),
        ..scope
    };
    let empty = ReadScope {
        allowed: &Default::default(),
        ..scope
    };
    for denied in [empty, foreign] {
        assert!(directory.search(&denied, &oversized).unwrap().is_empty());
    }
}

#[test]
fn approved_preview_to_original_round_trip() {
    let root = SampleDir::new();
    let source = ReadOnlyDirectory::new(root.path(), root.files()).unwrap();
    let mut directory = backend();
    assert_eq!(
        directory.info().require(&[Capability::InPlaceSearch]),
        Err(Error::Unsupported(Capability::InPlaceSearch))
    );
    let allowed = corpus()
        .into_iter()
        .take(3)
        .map(|item| item.entry.citation)
        .collect();
    let reader = ReadScope {
        call: call(TEAM, B),
        allowed: &allowed,
    };
    let approved = source.preview(&reader).unwrap();
    assert_eq!(approved.len(), 3);
    let writer = call(TEAM, PUBLISHER);
    let batch = Batch {
        target: approved[0].citation.version.clone(),
        generation: 1,
        policy_rev: 1,
    };
    directory.stage(&writer, &batch, &approved).unwrap();
    for entry in approved {
        let original = source.read(&reader, &entry.citation).unwrap();
        directory.put(&writer, &batch, original).unwrap();
    }
    directory.publish(&writer, &batch).unwrap();
    let hits = directory.search(&reader, "no gain").unwrap();
    assert_eq!(hits.len(), 1);
    let citation = &hits[0].citation;
    source.authorize(&reader, citation).unwrap();
    let text = source.read(&reader, citation).unwrap().text;
    assert_eq!(directory.expand(&reader, citation), Ok(text));
}

#[test]
fn approved_site_fixture_is_searchable_only_with_exact_grants() {
    use ant_ports::{Citation, Entry, Kind, Version};
    use serde_json::Value;
    use sha2::{Digest, Sha256};
    use std::path::Path;

    let fixture: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/scenario.yaml")).unwrap();
    let grant = &fixture["synthetic_grants"]["svc-results"];
    let version = Version {
        group_id: TEAM.into(),
        source_id: "svc-results".into(),
        revision: grant["snapshot"].as_str().unwrap().into(),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/svc-results");
    let mut files = Vec::new();
    for name in ["full", "steady"] {
        let path = format!("{name}/summary.json");
        let digest = Sha256::digest(std::fs::read(root.join(&path)).unwrap());
        assert_eq!(grant["sha256"][&path], format!("{digest:x}"));
        let entry = Entry {
            citation: Citation {
                version: version.clone(),
                asset_id: name.into(),
            },
            kind: Kind::Summary,
            audience: [A.into(), B.into()].into(),
            sha256: digest.into(),
        };
        files.push((entry, path.into()));
    }
    let allowed = files
        .iter()
        .map(|(entry, _)| entry.citation.clone())
        .collect();
    let reader = ReadScope {
        call: call(TEAM, B),
        allowed: &allowed,
    };
    let source = ReadOnlyDirectory::new(&root, files).unwrap();
    let manifest = source.preview(&reader).unwrap();
    let batch = Batch {
        target: version,
        generation: 1,
        policy_rev: 1,
    };
    let originals = manifest
        .iter()
        .map(|entry| source.read(&reader, &entry.citation).unwrap())
        .collect();
    ant_memory::verify_snapshot(batch.clone(), originals).unwrap();
    let writer = call(TEAM, PUBLISHER);
    let mut directory = backend();
    directory.stage(&writer, &batch, &manifest).unwrap();
    for entry in manifest {
        directory
            .put(
                &writer,
                &batch,
                source.read(&reader, &entry.citation).unwrap(),
            )
            .unwrap();
    }
    directory.publish(&writer, &batch).unwrap();

    let restricted = ReadScope {
        call: call(TEAM, C),
        ..reader
    };
    let query = "denominator unverified";
    assert!(directory.search(&restricted, query).unwrap().is_empty());
    let hits = directory.search(&reader, query).unwrap();
    assert_eq!(hits.len(), 2);
    let mut starts = Vec::new();
    for hit in hits {
        let citation = &hit.citation;
        assert_eq!(directory.expand(&restricted, citation), Err(Error::Denied));
        let report: Value =
            serde_json::from_str(&directory.expand(&reader, citation).unwrap()).unwrap();
        starts.push(report["window"]["start_s"].as_u64().unwrap());
        directory.withdraw(&writer, citation).unwrap();
        assert_eq!(directory.expand(&reader, citation), Err(Error::Denied));
    }
    starts.sort_unstable();
    assert_eq!(starts, [0, 60]);
    assert!(directory.search(&reader, query).unwrap().is_empty());
}
