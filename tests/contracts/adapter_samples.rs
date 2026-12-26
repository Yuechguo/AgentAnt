//! Shared synthetic inputs and the same visibility oracle for both ports.

use std::collections::BTreeSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use ant_ports::{Call, Citation, Entry, Error, Kind, Original, ReadScope, Result, Version};
use sha2::{Digest, Sha256};

pub const TEAM: &str = "pd-routing";
pub const LAB: &str = "isolated-lab";
pub const A: &str = "route-a";
pub const B: &str = "cache-b";
pub const C: &str = "review-c";

pub fn call<'a>(group_id: &'a str, subject: &'a str) -> Call<'a> {
    static ACTIVE: AtomicBool = AtomicBool::new(false);
    Call {
        group_id,
        subject,
        deadline: Instant::now() + Duration::from_secs(30),
        cancelled: &ACTIVE,
    }
}

pub fn interrupted(call: Call<'_>) -> [(Call<'_>, Error); 2] {
    static CANCELLED: AtomicBool = AtomicBool::new(true);
    [
        (
            Call {
                deadline: Instant::now(),
                ..call
            },
            Error::DeadlineExceeded,
        ),
        (
            Call {
                cancelled: &CANCELLED,
                ..call
            },
            Error::Cancelled,
        ),
    ]
}

pub fn corpus() -> [Original; 5] {
    let sample =
        |group: &str, revision: &str, asset: &str, kind, readers: &[&str], text: &str| Original {
            entry: Entry {
                citation: Citation {
                    version: Version {
                        group_id: group.into(),
                        source_id: "git-methods".into(),
                        revision: revision.into(),
                    },
                    asset_id: asset.into(),
                },
                kind,
                audience: readers.iter().map(|s| s.to_string()).collect(),
                sha256: Sha256::digest(text.as_bytes()).into(),
            },
            text: text.into(),
        };
    [
        sample(
            TEAM,
            "rev-a",
            "method",
            Kind::Method,
            &[A, B, C],
            "Align the windows first.",
        ),
        sample(
            TEAM,
            "rev-a",
            "negative",
            Kind::Counterexample,
            &[A, B, C],
            "0–600 vs 60–600: no gain proven.",
        ),
        sample(
            TEAM,
            "rev-a",
            "skill",
            Kind::ReadOnlySkill,
            &[B],
            "SYNTHETIC-B-ONLY read-only skill",
        ),
        sample(
            LAB,
            "rev-a",
            "method",
            Kind::Method,
            &[A],
            "SYNTHETIC-LAB-ONLY",
        ),
        sample(
            TEAM,
            "rev-b",
            "method",
            Kind::Method,
            &[A, B, C],
            "Align windows and check denominators.",
        ),
    ]
}

pub struct SampleDir(PathBuf);

impl Drop for SampleDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl SampleDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let run = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("ant-d31-{}-{run}", std::process::id()));
        // Never reuse or clean a preexisting directory.
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }

    pub fn files(&self) -> Vec<(Entry, PathBuf)> {
        fs::write(self.0.join("unlisted.md"), "SYNTHETIC-UNLISTED").unwrap();
        let paths = [
            "method.md",
            "negative.md",
            "SKILL.md",
            "lab.md",
            "renamed.md",
        ];
        corpus()
            .into_iter()
            .zip(paths)
            .map(|(original, path)| {
                fs::write(self.0.join(path), original.text).unwrap();
                (original.entry, path.into())
            })
            .collect()
    }
}

pub fn verify_reads(
    list: impl Fn(&ReadScope) -> Result<Vec<Citation>>,
    read: impl Fn(&ReadScope, &Citation) -> Result<String>,
) {
    let [method, negative, skill, lab, _] = corpus();
    let first = method.entry.citation;
    let other = lab.entry.citation;
    let restricted = skill.entry.citation;
    let counterexample = negative.entry.citation;
    let mut missing = first.clone();
    missing.version.revision = "missing".into();
    let unlisted = Citation {
        asset_id: "unlisted".into(),
        ..first.clone()
    };
    let all = BTreeSet::from([
        first.clone(),
        other.clone(),
        restricted.clone(),
        counterexample.clone(),
        missing,
        unlisted,
    ]);
    let reader = ReadScope {
        call: call(TEAM, B),
        allowed: &all,
    };
    for (group, subject, mut expected) in [
        (TEAM, B, vec![&first, &counterexample, &restricted]),
        (TEAM, C, vec![&first, &counterexample]),
        (TEAM, A, vec![&first, &counterexample]),
        (LAB, A, vec![&other]),
        (LAB, B, vec![]),
    ] {
        let scope = ReadScope {
            call: call(group, subject),
            ..reader
        };
        let mut actual = list(&scope).unwrap();
        actual.sort();
        expected.sort();
        assert_eq!(actual.iter().collect::<Vec<_>>(), expected);
        for id in all.iter().filter(|id| !expected.contains(id)) {
            assert_eq!(read(&scope, id), Err(Error::Denied));
        }
    }
    assert_eq!(read(&reader, &restricted), Ok(skill.text));
    assert_eq!(read(&reader, &counterexample), Ok(negative.text));
    assert_eq!(read(&reader, &first), Ok(method.text));
    let switched = ReadScope {
        call: call(LAB, A),
        ..reader
    };
    assert_eq!(read(&switched, &other), Ok(lab.text));

    let empty = ReadScope {
        allowed: &BTreeSet::new(),
        ..reader
    };
    assert!(list(&empty).unwrap().is_empty());
    assert_eq!(read(&empty, &restricted), Err(Error::Denied));
    for (call, error) in interrupted(reader.call) {
        let stopped = ReadScope { call, ..reader };
        assert_eq!(list(&stopped), Err(error));
        assert_eq!(read(&stopped, &first), Err(error));
    }
}
