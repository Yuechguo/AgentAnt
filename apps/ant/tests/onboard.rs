//! Local preflight and private-store tests. No TLS server, browser, or login.

use std::{
    fs::{self, DirBuilder, OpenOptions, Permissions},
    os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
    path::PathBuf,
    process::Command,
};

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use uuid::Uuid;

const ORIGIN: &str = "https://127.0.0.1:1/";
const START: &str = "onboard --agent abc --group mlse-team --start-only";
const RESUME: &str = "onboard --resume 012345ABCDEF";

struct Home(PathBuf);

impl Drop for Home {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

impl Home {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!("ant-onboard-{}", Uuid::new_v4()));
        DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    fn cli(&self, args: &str) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_agentant"));
        command
            .current_dir(&self.0)
            .env("HOME", &self.0)
            .env_remove("AGENTANT_TOKEN")
            .env_remove("AGENTANT_URL")
            .env_remove("AGENTANT_CA_FILE")
            .env_remove("AGENTANT_INTRANET_HTTP_ORIGIN")
            .env("AGENTANT_TRUSTED_ORIGIN", ORIGIN)
            .args(args.split_whitespace());
        command
    }

    fn run(&self, args: &str, exit: i32) -> Value {
        check(&mut self.cli(args), exit)
    }

    fn save(&self, data: &Value) -> PathBuf {
        let dir = self.0.join(".agentant");
        if !dir.exists() {
            DirBuilder::new().mode(0o700).create(&dir).unwrap();
        }
        let path = dir.join(format!("{}.json", ORIGIN.replace('/', "_")));
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        serde_json::to_writer(file, data).unwrap();
        path
    }
}

fn check(command: &mut Command, exit: i32) -> Value {
    let output = command.output().unwrap();
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("private-") && !text.contains(&"d".repeat(64)));
        assert!(!text.contains("\"token\"") && !text.contains("device_code"));
    }
    assert_eq!(output.status.code(), Some(exit));
    assert_ne!(output.stdout.is_empty(), output.stderr.is_empty());
    serde_json::from_slice(if output.stdout.is_empty() {
        &output.stderr
    } else {
        &output.stdout
    })
    .unwrap()
}

#[test]
fn onboarding_rejects_unpinned_origins_secrets_and_mixed_selectors_before_storage() {
    let home = Home::new();
    check(home.cli(START).env_remove("AGENTANT_TRUSTED_ORIGIN"), 2);
    check(
        home.cli(START)
            .env_remove("AGENTANT_TRUSTED_ORIGIN")
            .env("AGENTANT_URL", ORIGIN),
        2,
    );
    check(home.cli(START).env("AGENTANT_TOKEN", "private-legacy"), 2);
    for args in [
        "onboard --agent abc",
        "onboard --group team",
        "onboard --agent abc --group team --owner alice",
        "onboard --agent abc --group team --server https://127.0.0.1:2",
        "onboard --agent abc --group team --password private-value",
        "onboard --resume private-value",
        "onboard --resume 012345abcdef",
        "onboard --resume 012345ABCDEF --start-only",
        "group create-delegated g --grant 669b0b42-2514-4110-83ee-c71ad70c3df2 --key create",
    ] {
        assert_eq!(home.run(args, 2)["code"], "invalid_input");
    }
    assert!(!home.0.join(".agentant").exists());
}

#[test]
fn private_http_is_explicit_exact_and_cannot_exchange_login_credentials() {
    const HTTP: &str = "http://10.2.3.4:8787";
    const PIN: &str = "AGENTANT_INTRANET_HTTP_ORIGIN";
    let home = Home::new();
    let cli = |args: &str| {
        let mut cmd = home.cli(args);
        cmd.env_remove("AGENTANT_TRUSTED_ORIGIN").env(PIN, HTTP);
        cmd
    };
    // The valid selection reaches the empty store. All other cases must
    // stop before any connection, secret read or store creation.
    check(&mut cli(RESUME), 3);
    check(home.cli(RESUME).env(PIN, HTTP), 2);
    check(home.cli(RESUME).env("AGENTANT_TRUSTED_ORIGIN", HTTP), 2);
    check(cli(RESUME).env_remove(PIN).env("AGENTANT_URL", HTTP), 2);
    check(cli(RESUME).env("AGENTANT_TOKEN", "private-legacy"), 2);
    check(cli(RESUME).env("AGENTANT_CA_FILE", "/unused"), 2);
    check(cli(RESUME).env("AGENTANT_URL", "http://10.2.3.5:8787"), 2);
    check(cli(RESUME).env(PIN, "http://203.0.113.1:8787"), 2);
    check(
        &mut cli(&format!("{RESUME} --server http://10.2.3.4:8788")),
        2,
    );
    for option in ["--access-token-file", "--proof-file"] {
        let args = format!("login --device desk {option} /unused");
        assert!(
            check(&mut cli(&args), 2)["safe_message"]
                .as_str()
                .unwrap()
                .contains("only for the lab")
        );
    }
    assert!(!home.0.join(".agentant").exists());
}

#[test]
fn resume_requires_the_same_private_scope_and_consumes_an_expired_code() {
    let home = Home::new();
    let mut data = json!({"origin":ORIGIN,"profiles":[],"pending":[{
        "device_code":"d".repeat(64),
        "enrollment":{"origin":ORIGIN,"device_id":"desk","agent_id":"abc","group_id":"mlse-team",
            "user_code":"012345ABCDEF","interval_seconds":2,"expires_at":1}
    }]});
    let path = home.save(&data);
    for constraint in ["--group other", "--agent other", "--device other"] {
        home.run(&format!("{RESUME} {constraint}"), 2);
    }
    fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
    home.run(RESUME, 2);
    fs::set_permissions(&path, Permissions::from_mode(0o600)).unwrap();

    // A concurrent poller owns redemption even when this process sees expiry.
    let id = Sha256::digest(format!("{ORIGIN}012345ABCDEF"));
    let lock = path.with_file_name(format!(".poll-{id:x}.lock"));
    let held = OpenOptions::new()
        .read(true)
        .write(true)
        .mode(0o600)
        .create_new(true)
        .open(&lock)
        .unwrap();
    held.lock().unwrap();
    home.run(RESUME, 2);
    drop(held);
    assert_eq!(home.run(RESUME, 3)["status"], "expired");
    assert!(!lock.exists());
    assert_eq!(path.metadata().unwrap().mode() & 0o777, 0o600);
    assert!(!fs::read_to_string(&path).unwrap().contains(&"d".repeat(64)));
    assert_eq!(home.run(RESUME, 3)["code"], "authorization_required");

    data["pending"][0]["enrollment"]["origin"] = json!("https://127.0.0.1:2/");
    home.save(&data);
    assert_eq!(home.run(RESUME, 5)["code"], "credential_store_error");
}

#[test]
fn device_parent_is_not_a_login_or_owner_confirmation_even_with_a_real_owner_present() {
    let home = Home::new();
    let (sid, parent, login) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let mut data = json!({"origin":ORIGIN,"profiles":[],"devices":[{
        "metadata":{"workspace_id":"intranet","owner_id":"alice","device_id":"desk",
            "login_id":parent,"session_id":sid,"group_id":"mlse-team","agent_id":"abc",
            "membership_epoch":1,"expires_at":4_102_444_800_u64},
        "token":format!("private-device-{sid}")
    }]});
    home.save(&data);
    for args in [
        "agents",
        "init",
        "logout",
        "group create g --key create",
        "members mlse-team",
    ] {
        home.run(args, 3);
    }
    home.run(&format!("--session {sid} agents"), 2);
    home.run(&format!("--session {sid} members other"), 3);
    home.run(&format!("--session {sid} --device other whoami"), 3);
    home.run(&format!("--session {sid} --login {parent} whoami"), 3);
    home.run(&format!("--login {parent} agents"), 3);

    data["profiles"] = json!([{"login":{"metadata":{"workspace_id":"intranet","owner_id":"alice",
        "login_id":login,"device_id":"desk","expires_at":4_102_444_800_u64},
        "token":"private-owner"},"sessions":[]}]);
    home.save(&data);
    for id in [login, parent] {
        home.run(&format!("--session {sid} --confirm-owner {id} whoami"), 3);
    }
    // Target validation follows credential selection and precedes network I/O.
    // The real Owner and the exact device session must each be unambiguous.
    let delegated = format!(
        "--session {sid} group create-delegated bad/name --grant {} --key create",
        Uuid::new_v4()
    );
    for args in ["group create bad/name --key create", &delegated] {
        assert_eq!(
            home.run(args, 2)["safe_message"],
            "invalid target identifier"
        );
    }
}
