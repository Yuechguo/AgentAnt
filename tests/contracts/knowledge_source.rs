//! Include from an adapter test with `samples` and a fresh `source()` fixture.

use ant_ports::{Adapter, Capability, KnowledgeSource, ReadScope};

use super::{samples::*, source};

#[test]
fn preview_authorization_and_reads_agree_on_exact_grants() {
    let (_fixture, source) = source();
    source
        .info()
        .require(&[
            Capability::Preview,
            Capability::ReadVersion,
            Capability::Authorize,
            Capability::Cancel,
        ])
        .unwrap();
    verify_reads(
        |scope| {
            Ok(source
                .preview(scope)?
                .into_iter()
                .map(|entry| entry.citation)
                .collect())
        },
        |scope, id| {
            let read = source.read(scope, id);
            assert_eq!(
                source.authorize(scope, id),
                read.as_ref().map(|_| ()).map_err(|e| *e)
            );
            read.map(|original| original.text)
        },
    );
}

#[test]
fn rename_and_revision_do_not_retarget_a_known_reference() {
    let (_fixture, source) = source();
    let [old, _, _, _, renamed] = corpus();
    let scope = ReadScope {
        call: call(TEAM, B),
        allowed: &[old.entry.citation.clone(), renamed.entry.citation.clone()].into(),
    };
    let preview = source.preview(&scope).unwrap();
    assert_eq!(preview.len(), 2);
    for expected in [old, renamed] {
        assert!(preview.contains(&expected.entry));
        let actual = source.read(&scope, &expected.entry.citation).unwrap();
        assert!(actual.entry == expected.entry);
        assert_eq!(actual.text, expected.text);
    }
}
