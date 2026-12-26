use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{Arc, Mutex, atomic::AtomicBool};
use std::time::{Duration, Instant};

use ant_application::access::*;
use ant_application::{Error, Result};
use ant_knowledge::ReadOnlyDirectory;
use ant_memory::ControlledDirectory;
use ant_ports::{
    self as p, Adapter, AdapterInfo, Batch, BuildState, Call, Capability, Citation, Entry, Hit,
    Kind, KnowledgeSource, MemoryBackend, Original, ReadScope, Version,
};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const STREAM: Uuid = Uuid::from_u128(1);
const BINDING: Uuid = Uuid::from_u128(2);
const APPROVAL: Uuid = Uuid::from_u128(3);
const GROUP: &str = "pd-routing";
static ACTIVE: AtomicBool = AtomicBool::new(false);

fn reader() -> Subject {
    Subject {
        workspace_id: "lab".into(),
        group_id: GROUP.into(),
        owner_id: "user-b".into(),
        agent_id: "cache-b".into(),
        membership_epoch: 1,
        view_id: Uuid::from_u128(4),
    }
}

fn pin(source: &str, asset: &str, revision: &str) -> Citation {
    Citation {
        version: Version {
            group_id: GROUP.into(),
            source_id: source.into(),
            revision: revision.into(),
        },
        asset_id: asset.into(),
    }
}

fn git() -> Citation {
    pin("git-methods", "method", "rev-a")
}

fn report() -> Citation {
    pin("svc-results", "full", "ev-12@r5")
}

fn card() -> Citation {
    pin("contexts", "ctx-a7", "3")
}

fn rights() -> Rights {
    use Action::*;
    Rights {
        allow: [Read, Search, Publish, Share, Notify, Prompt].into(),
        deny: BTreeSet::new(),
        valid_from: 10,
        expires_at: 100,
    }
}

fn grants() -> [(Citation, Grant); 3] {
    let grant = |id, basis| Grant {
        id: Uuid::from_u128(id),
        rights: rights(),
        basis,
    };
    let mut evidence = grant(
        12,
        Basis::ApprovedSnapshot {
            approval_id: APPROVAL,
            approved_by: "user-b".into(),
        },
    );
    evidence.rights.deny.insert(Action::Share);
    evidence.rights.expires_at = 60;
    let mut context = grant(
        13,
        Basis::Object {
            references: [git(), report()].into(),
        },
    );
    context.rights.expires_at = 50;
    [
        (
            git(),
            grant(
                11,
                Basis::Inherit {
                    binding_id: BINDING,
                },
            ),
        ),
        (report(), evidence),
        (card(), context),
    ]
}

// Separate from Policy and the directory. A failed append can mean lost reply.
struct Log {
    data: Mutex<(Checkpoint, Vec<Record>)>,
    lose_reply: bool,
}

impl Log {
    fn new(head: Checkpoint, records: Vec<Record>) -> Self {
        Self {
            data: Mutex::new((head, records)),
            lose_reply: false,
        }
    }
}

impl Journal for Log {
    fn checkpoint(&self) -> Result<Checkpoint> {
        Ok(self.data.lock().unwrap().0)
    }

    fn records(&self) -> Result<Vec<Record>> {
        Ok(self.data.lock().unwrap().1.clone())
    }

    fn append(&self, expected: Checkpoint, record: Record, next: Checkpoint) -> Result<()> {
        let mut data = self.data.lock().unwrap();
        if data.0 != expected {
            return Err(Error::Stale);
        }
        data.1.push(record);
        data.0 = next;
        if self.lose_reply {
            Err(Error::Unavailable)
        } else {
            Ok(())
        }
    }
}

// Synthetic *live* authority. The immutable G0 directory is not a live ACL.
#[derive(Default)]
struct Authority {
    error: Cell<Option<p::Error>>,
    probes: Cell<usize>,
}

impl Adapter for Authority {
    fn info(&self) -> AdapterInfo {
        AdapterInfo {
            interface_version: p::INTERFACE_VERSION,
            capabilities: &[Capability::Authorize],
            max_items: 1,
            max_bytes_per_item: 0,
        }
    }
}

impl KnowledgeSource for Authority {
    fn authorize(&self, scope: &ReadScope, id: &Citation) -> p::Result<()> {
        assert_eq!(scope.call.subject, reader().port_subject());
        assert_eq!(scope.allowed, &[git()].into());
        assert!(scope.grants(id));
        self.probes.set(self.probes.get() + 1);
        self.error.get().map_or(Ok(()), Err)
    }

    fn preview(&self, _: &ReadScope) -> p::Result<Vec<Entry>> {
        unreachable!()
    }
    fn read(&self, _: &ReadScope, _: &Citation) -> p::Result<Original> {
        unreachable!()
    }
}

struct Fixture<'a> {
    subject: Subject,
    log: Arc<Log>,
    revocations: Arc<Revocations>,
    policy: Policy,
    authorities: BTreeMap<Uuid, &'a dyn KnowledgeSource>,
}

impl<'a> Fixture<'a> {
    fn new(authority: &'a dyn KnowledgeSource) -> Self {
        let log = Arc::new(Log::new(Checkpoint::empty(STREAM), vec![]));
        let revocations = Arc::new(Revocations::replay(STREAM, log.clone()).unwrap());
        let policy = Policy::new(reader(), rights(), grants(), revocations.clone()).unwrap();
        Self {
            subject: reader(),
            log,
            revocations,
            policy,
            authorities: [(BINDING, authority)].into(),
        }
    }

    fn access(&self) -> Access<'_> {
        Access {
            subject: &self.subject,
            policy: &self.policy,
            authorities: &self.authorities,
            now: &|| 20,
            deadline: Instant::now() + Duration::from_secs(30),
            cancelled: &ACTIVE,
        }
    }
}

// The backend audience intentionally includes both approved reports. Only
// "full" is in the platform view. Use the frozen D06 digests and both D31 ports.
fn directory() -> ControlledDirectory {
    let mut backend = ControlledDirectory::new("publisher");
    let writer = Call {
        subject: "publisher",
        group_id: GROUP,
        deadline: Instant::now() + Duration::from_secs(30),
        cancelled: &ACTIVE,
    };
    let audience = reader().port_subject();
    let fixtures: serde_json::Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/scenario.yaml")).unwrap();
    let approval = &fixtures["synthetic_grants"]["svc-results"];
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/svc-results");
    let files = ["full", "steady"].map(|name| {
        let path = format!("{name}/summary.json");
        let digest = Sha256::digest(std::fs::read(root.join(&path)).unwrap());
        assert_eq!(approval["sha256"][&path], format!("{digest:x}"));
        let entry = Entry {
            citation: pin("svc-results", name, approval["snapshot"].as_str().unwrap()),
            audience: [audience.clone()].into(),
            kind: Kind::Summary,
            sha256: digest.into(),
        };
        (entry, path.into())
    });
    let allowed = files.iter().map(|(e, _)| e.citation.clone()).collect();
    let source = ReadOnlyDirectory::new(&root, files).unwrap();
    let scope = ReadScope {
        call: Call {
            subject: &audience,
            ..writer
        },
        allowed: &allowed,
    };
    let manifest = source.preview(&scope).unwrap();
    let batch = Batch {
        target: report().version,
        generation: 1,
        policy_rev: 1,
    };
    backend.stage(&writer, &batch, &manifest).unwrap();
    for entry in manifest {
        backend
            .put(
                &writer,
                &batch,
                source.read(&scope, &entry.citation).unwrap(),
            )
            .unwrap();
    }
    backend.publish(&writer, &batch).unwrap();

    let text = "Align the windows first.".to_owned();
    let entry = Entry {
        citation: git(),
        kind: Kind::Method,
        audience: [audience].into(),
        sha256: Sha256::digest(text.as_bytes()).into(),
    };
    let batch = Batch {
        target: git().version,
        ..batch
    };
    backend
        .stage(&writer, &batch, std::slice::from_ref(&entry))
        .unwrap();
    backend
        .put(&writer, &batch, Original { entry, text })
        .unwrap();
    backend.publish(&writer, &batch).unwrap();
    backend
}

// Deterministic race: change the ACL after the real lookup, before releasing it.
struct Witness<'a> {
    backend: &'a ControlledDirectory,
    after: &'a dyn Fn(&ReadScope),
    extra: Option<Citation>,
}

impl Adapter for Witness<'_> {
    fn info(&self) -> AdapterInfo {
        self.backend.info()
    }
}

impl MemoryBackend for Witness<'_> {
    fn search(&self, scope: &ReadScope, query: &str) -> p::Result<Vec<Hit>> {
        let mut hits = self.backend.search(scope, query)?;
        (self.after)(scope);
        if let Some(id) = &self.extra {
            hits.push(Hit {
                citation: id.clone(),
                kind: Kind::Summary,
                snippet: "forged".into(),
            });
        }
        Ok(hits)
    }
    fn expand(&self, scope: &ReadScope, id: &Citation) -> p::Result<String> {
        let text = self.backend.expand(scope, id)?;
        (self.after)(scope);
        Ok(text)
    }
    fn stage(&mut self, _: &Call, _: &Batch, _: &[Entry]) -> p::Result<()> {
        unreachable!()
    }
    fn put(&mut self, _: &Call, _: &Batch, _: Original) -> p::Result<()> {
        unreachable!()
    }
    fn status(&self, _: &Call, _: &Batch) -> p::Result<BuildState> {
        unreachable!()
    }
    fn publish(&mut self, _: &Call, _: &Batch) -> p::Result<()> {
        unreachable!()
    }
    fn withdraw(&mut self, _: &Call, _: &Citation) -> p::Result<()> {
        unreachable!()
    }
    fn cleanup(&mut self, _: &Call, _: &Citation) -> p::Result<()> {
        unreachable!()
    }
}

#[test]
fn known_ids_do_not_cross_subject_epoch_view_or_revision() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    assert_eq!(reader().check_group(GROUP), Ok(()));
    assert_eq!(reader().check_group("isolated-lab"), Err(Error::NotFound));
    for other in [
        Subject {
            workspace_id: "another".into(),
            ..reader()
        },
        Subject {
            group_id: "isolated-lab".into(),
            ..reader()
        },
        Subject {
            agent_id: "notes-a".into(),
            ..reader()
        },
        Subject {
            owner_id: "user-c".into(),
            ..reader()
        },
        Subject {
            view_id: Uuid::new_v4(),
            ..reader()
        },
        Subject {
            membership_epoch: 2,
            ..reader()
        },
    ] {
        let access = Access {
            subject: &other,
            ..f.access()
        };
        assert_eq!(
            access.authorize(Action::Read, &card()),
            Err(Error::NotFound)
        );
        assert_eq!(access.authorize(Action::Read, &git()), Err(Error::NotFound));
    }
    let mut other = card();
    other.version.group_id = "isolated-lab".into();
    for id in [
        other,
        pin("contexts", "ctx-a7", "4"),
        pin("git-methods", "method", "rev-b"),
    ] {
        assert_eq!(
            f.access().authorize(Action::Read, &id),
            Err(Error::NotFound)
        );
    }
    assert_eq!(live.probes.get(), 0);
}

#[test]
fn card_and_every_dependency_require_the_action_and_unexpired_grants() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let now = Cell::new(10);
    let a = Access {
        now: &|| now.get(),
        ..f.access()
    };
    let stamp = a.authorize(Action::Read, &card()).unwrap();
    assert!(a.authorize(Action::Publish, &git()).is_ok());
    assert!(a.authorize(Action::Share, &git()).is_ok());
    let before = live.probes.get();
    live.error.set(Some(p::Error::Unavailable));
    assert_eq!(a.authorize(Action::Share, &card()), Err(Error::NotFound));
    assert_eq!(
        live.probes.get(),
        before,
        "local deny must precede any probe"
    );
    live.error.set(None);
    assert_eq!(a.authorize(Action::Export, &card()), Err(Error::NotFound));
    assert_eq!(
        a.recheck(Action::Prompt, &card(), &stamp),
        Err(Error::NotFound)
    );
    assert_eq!(
        a.recheck(Action::Read, &git(), &stamp),
        Err(Error::NotFound)
    );
    now.set(50);
    assert_eq!(
        a.recheck(Action::Read, &card(), &stamp),
        Err(Error::NotFound)
    );
    assert!(a.authorize(Action::Read, &report()).is_ok());
    now.set(60);
    assert_eq!(a.authorize(Action::Read, &report()), Err(Error::NotFound));
    now.set(9);
    assert_eq!(a.authorize(Action::Read, &git()), Err(Error::NotFound));

    let [method, _, context] = grants();
    let missing =
        Policy::new(reader(), rights(), [method, context], f.revocations.clone()).unwrap();
    let a = Access {
        policy: &missing,
        ..f.access()
    };
    assert_eq!(a.authorize(Action::Notify, &card()), Err(Error::NotFound));
    assert_eq!(live.probes.get(), before);
}

#[test]
fn cancellation_missing_authority_and_read_denial_never_widen_the_scope() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let cancelled = Access {
        cancelled: &AtomicBool::new(true),
        ..f.access()
    };
    assert_eq!(
        cancelled.authorize(Action::Read, &git()),
        Err(Error::Unavailable)
    );
    let late = Access {
        deadline: Instant::now(),
        ..f.access()
    };
    assert_eq!(
        late.authorize(Action::Read, &git()),
        Err(Error::Unavailable)
    );
    let offline = Access {
        authorities: &BTreeMap::new(),
        ..f.access()
    };
    assert_eq!(
        offline.authorize(Action::Read, &git()),
        Err(Error::Unavailable)
    );
    assert!(offline.authorize(Action::Read, &report()).is_ok());
    let mut ceiling = rights();
    ceiling.deny.insert(Action::Read);
    let policy = Policy::new(reader(), ceiling, grants(), f.revocations.clone()).unwrap();
    let blocked = Access {
        policy: &policy,
        ..f.access()
    };
    assert_eq!(
        blocked.authorize(Action::Prompt, &git()),
        Err(Error::NotFound)
    );
    assert_eq!(live.probes.get(), 0);
}

#[test]
fn only_exact_authorized_pins_reach_the_index_and_empty_means_no_call() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let a = f.access();
    let directory = directory();
    let backend = Witness {
        backend: &directory,
        after: &|scope| assert_eq!(scope.allowed, &[git(), report()].into()),
        extra: None,
    };
    let results = a.search(&backend, "denominator unverified").unwrap();
    assert!(!results.incomplete);
    assert_eq!(results.hits.len(), 1);
    assert_eq!(results.hits[0].citation, report());
    assert_eq!(live.probes.get(), 2);
    assert!(
        a.expand(&directory, &report())
            .unwrap()
            .contains("synthetic-full")
    );
    assert_eq!(a.expand(&directory, &card()), Err(Error::NotFound));
    let hidden = pin("svc-results", "steady", "ev-12@r5");
    assert_eq!(a.expand(&directory, &hidden), Err(Error::NotFound));
    let escaped = Witness {
        extra: Some(hidden),
        ..backend
    };
    assert!(matches!(a.search(&escaped, ""), Err(Error::Unavailable)));

    f.revocations
        .revoke(Revocation::Binding(BINDING), None, 20)
        .unwrap();
    f.revocations
        .revoke(Revocation::Approval(APPROVAL), None, 20)
        .unwrap();
    let empty = Witness {
        after: &|_| panic!("empty read reached index"),
        ..escaped
    };
    assert!(a.search(&empty, "").unwrap().hits.is_empty());
    assert_eq!(a.authorize(Action::Read, &card()), Err(Error::NotFound));
}

#[test]
fn outage_is_not_reconciliation_and_a_confirmed_denial_survives_recovery() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let a = f.access();
    let backend = directory();
    let cached = a.authorize(Action::Read, &card()).unwrap();
    let other = a.authorize(Action::Read, &report()).unwrap();
    live.error.set(Some(p::Error::Unavailable));
    assert_eq!(a.expand(&backend, &git()), Err(Error::Unavailable));
    assert_eq!(
        a.recheck(Action::Read, &card(), &cached),
        Err(Error::Unavailable)
    );
    assert_eq!(a.reconcile(), Err(Error::Unavailable));
    assert!(f.log.records().unwrap().is_empty());
    let partial = a.search(&backend, "").unwrap();
    assert!(partial.incomplete);
    assert_eq!(partial.hits.len(), 1);
    assert_eq!(partial.hits[0].citation, report());
    assert!(a.expand(&backend, &report()).is_ok());

    live.error.set(Some(p::Error::Denied));
    assert_eq!(a.expand(&backend, &git()), Err(Error::NotFound));
    assert_eq!(a.authorize(Action::Notify, &card()), Err(Error::NotFound));
    assert_eq!(a.reconcile(), Ok(1));
    live.error.set(None);
    assert_eq!(a.reconcile(), Ok(0));
    assert_eq!(a.expand(&backend, &git()), Err(Error::NotFound));
    assert_eq!(
        a.recheck(Action::Read, &report(), &other),
        Err(Error::NotFound)
    );
    assert_eq!(a.authorize(Action::Read, &report()).unwrap().revision(), 1);
    let record = &f.log.records().unwrap()[0];
    assert_eq!(record.source_observed_at, Some(20));
    assert_eq!(record.target, Revocation::Grant(Uuid::from_u128(11)));
}

#[test]
fn changes_during_external_reads_discard_even_successful_results() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let a = f.access();
    let directory = directory();
    let denied = Witness {
        backend: &directory,
        after: &|_| live.error.set(Some(p::Error::Denied)),
        extra: None,
    };
    assert!(matches!(a.search(&denied, "windows"), Err(Error::NotFound)));
    live.error.set(None);
    let now = Cell::new(20);
    let expired = Witness {
        after: &|_| now.set(60),
        ..denied
    };
    let timed = Access {
        now: &|| now.get(),
        ..f.access()
    };
    assert_eq!(timed.expand(&expired, &report()), Err(Error::NotFound));

    let changed = Witness {
        after: &|_| {
            f.revocations
                .revoke(Revocation::Approval(APPROVAL), None, 20)
                .unwrap();
        },
        ..expired
    };
    assert_eq!(a.expand(&changed, &git()), Err(Error::NotFound));
    assert!(a.expand(&directory, &git()).is_ok());
    assert_eq!(a.expand(&directory, &report()), Err(Error::NotFound));
    f.revocations
        .revoke(Revocation::Membership(reader().port_subject()), None, 20)
        .unwrap();
    assert_eq!(a.expand(&directory, &git()), Err(Error::NotFound));
}

#[test]
fn restore_requires_the_independent_head_and_all_unchanged_records() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let cached = f.access().authorize(Action::Read, &card()).unwrap();
    let behind = Arc::new(Revocations::replay(STREAM, f.log.clone()).unwrap());
    let policy = Policy::new(reader(), rights(), grants(), behind).unwrap();
    let stale = Access {
        policy: &policy,
        ..f.access()
    };
    for _ in 0..2 {
        assert_eq!(
            f.revocations
                .revoke(Revocation::Approval(APPROVAL), None, 21),
            Ok(1)
        );
    }
    f.revocations
        .revoke(Revocation::Binding(BINDING), None, 22)
        .unwrap();
    assert_eq!(
        stale.authorize(Action::Read, &card()),
        Err(Error::Unavailable)
    );
    let head = f.log.checkpoint().unwrap();
    let bytes = serde_json::to_vec(&f.log.records().unwrap()).unwrap();
    let records: Vec<Record> = serde_json::from_slice(&bytes).unwrap();
    let restore = |rows| Revocations::replay(STREAM, Arc::new(Log::new(head, rows)));
    let replayed = Arc::new(restore(records.clone()).unwrap());
    let old = Policy::new(reader(), rights(), grants(), replayed).unwrap();
    let a = Access {
        policy: &old,
        ..f.access()
    };
    assert_eq!(
        a.recheck(Action::Read, &card(), &cached),
        Err(Error::NotFound)
    );
    assert_eq!(a.authorize(Action::Read, &card()), Err(Error::NotFound));
    assert_eq!(a.authorize(Action::Read, &report()), Err(Error::NotFound));
    assert_eq!(a.authorize(Action::Read, &git()), Err(Error::NotFound));

    assert!(restore(vec![]).is_err());
    assert!(restore(vec![records[0].clone()]).is_err());
    assert!(restore(records.iter().rev().cloned().collect()).is_err());
    let mut tampered = records;
    tampered[0].target = Revocation::View(Uuid::new_v4());
    assert!(restore(tampered).is_err());
    assert!(Revocations::replay(Uuid::new_v4(), f.log).is_err());
}

#[test]
fn unknown_journal_commit_blocks_reads_until_verified_replay() {
    let live = Authority::default();
    let f = Fixture::new(&live);
    let mut log = Log::new(Checkpoint::empty(STREAM), vec![]);
    log.lose_reply = true;
    let log = Arc::new(log);
    let revocations = Arc::new(Revocations::replay(STREAM, log.clone()).unwrap());
    let policy = Policy::new(reader(), rights(), grants(), revocations.clone()).unwrap();
    let a = Access {
        policy: &policy,
        ..f.access()
    };
    assert_eq!(
        revocations.revoke(Revocation::View(reader().view_id), None, 20),
        Err(Error::Unavailable)
    );
    assert_eq!(a.authorize(Action::Read, &git()), Err(Error::Unavailable));
    let verified = Arc::new(Revocations::replay(STREAM, log).unwrap());
    let policy = Policy::new(reader(), rights(), grants(), verified).unwrap();
    let a = Access {
        policy: &policy,
        ..f.access()
    };
    assert_eq!(a.authorize(Action::Read, &git()), Err(Error::NotFound));
}
