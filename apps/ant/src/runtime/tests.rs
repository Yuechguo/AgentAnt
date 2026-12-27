use std::{env, fs, io::Write, os::unix::fs::OpenOptionsExt};

use clap::Parser;
use serde_json::json;
use uuid::Uuid;

use super::handler::Policy;
use crate::{Cli, CliResult};

#[test]
fn runtime_has_only_explicit_service_bound_commands() {
    let service = Uuid::new_v4();
    let request = Uuid::new_v4();
    let parses = |args: &str| {
        let line = format!("agentant runtime {args}");
        Cli::try_parse_from(line.split_whitespace()).is_ok()
    };
    for args in [
        format!("serve {service} --input config --once"),
        format!("serve {service} --input config --grant-file grant"),
        format!("queue {service} --after {request}"),
        format!("show {service} {request}"),
        format!("act {service} {request} --key k --input -"),
        format!("grant {service} --grant-file grant --ttl-seconds 90 --max-calls 3 --key k"),
        format!("grants --confirm-owner {request}"),
        format!("revoke {request} --key k"),
    ] {
        assert!(parses(&args));
    }
    for args in [
        format!("serve {service}"),
        format!("serve {service} --input cfg --exec program"),
        format!("serve {service} --input cfg --token synthetic"),
        format!("act {service} {request} --input -"),
        format!("act {service} {request} --key k --action accept"),
        format!("queue {service} --grant-file grant"),
        "queue ../outside".into(),
    ] {
        assert!(!parses(&args));
    }
}

fn read(spec: &str, service: Uuid) -> CliResult<Policy> {
    let path = env::temp_dir().join(format!("ant-runtime-{}.json", Uuid::new_v4()));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .unwrap();
    file.write_all(spec.as_bytes()).unwrap();
    let result = Policy::load(&path, service);
    fs::remove_file(path).unwrap();
    result
}

#[test]
fn handlers_require_a_unique_local_approval_and_budget() {
    let service = Uuid::new_v4();
    let spec = json!({"mode":"autonomous","max_calls":20,"concurrency":2,
    "handler":{"kind":"answers","answers":{
        "W01":{"output":{"answer":"yes"}},"W02":{"decline":"no data"}
    }}});
    let Ok(policy) = read(&spec.to_string(), service) else {
        panic!("valid synthetic policy")
    };
    assert!(policy.handles("W01") && policy.handles("W02") && !policy.handles("W03"));
    for (field, value) in [
        ("service_id", json!(Uuid::new_v4())),
        ("mode", json!("interactive")),
        ("max_calls", json!(0)),
        ("max_calls", json!(1001)),
        ("concurrency", json!(9)),
        ("handler", json!(null)),
        ("handler", json!({"kind":"answers","answers":{}})),
        (
            "handler",
            json!({"kind":"answers","answers":{"A":{"output":{"password":"private"}}}}),
        ),
        (
            "handler",
            json!({"kind":"answers","answers":{"A":{"decline":"ok","output":{"a":1}}}}),
        ),
        (
            "handler",
            json!({"kind":"exec","executable":"/bin/sh","argv":["-c"]}),
        ),
        ("command", json!("unapproved")),
    ] {
        let mut invalid = spec.clone();
        invalid[field] = value;
        assert!(read(&invalid.to_string(), service).is_err());
    }
    let duplicate = spec.to_string().replace("W02", "W01");
    assert!(read(&duplicate, service).is_err());
    let Ok(interactive) = read(r#"{"mode":"interactive"}"#, service) else {
        panic!("notify policy")
    };
    assert!(!interactive.handles("W01"));
}
