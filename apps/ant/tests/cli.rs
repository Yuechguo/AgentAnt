use std::process::Command;

fn cli(args: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_antcolony"));
    cmd.args(args.split_whitespace())
        .env_remove("HOME")
        .env_remove("ANTCOLONY_TOKEN")
        .env_remove("ANTCOLONY_URL");
    cmd
}

#[test]
fn requires_an_explicit_key_and_complete_fixed_target() {
    for args in [
        "send pd-routing cache-b question --body hello",
        "send g a info --body hello --key k --target-kind all",
        "send g a info --body hello --key k --thread-id not-a-uuid",
        "send g a info --body hello --key k --reply-to not-a-uuid",
        "claim pd-routing t-42 item-1 --item-version 1 --plan-rev plan-4",
        "resolve send_message pd-routing",
        "resolve claim_item pd-routing --key k",
        "resolve execute pd-routing --key k",
        "resolve owner login --key k",
        "resolve owner issue_session",
        "agent register agent-a",
        "group create new-group",
        "group invite new-group user-b",
        "group join new-group --agent agent-a",
        "group join new-group --key join",
        "session issue new-group --agent agent-a",
        "session issue new-group --key issue",
        "session revoke not-a-uuid --key revoke",
        "group disable-agent new-group agent-a",
        "group remove-member new-group user-b",
    ] {
        let output = cli(args).output().unwrap();
        assert_eq!(output.status.code(), Some(2), "{args}");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn rejects_misdirected_messages_without_echoing_the_body() {
    for args in [
        "send g other info --target-kind group",
        "send g g info --target-kind group --task t",
        "send g t info --target-kind task --task other",
        "send g a info --task bad/task",
    ] {
        let out = cli(args)
            .args(["--body", "private-text", "--key", "k"])
            .env("ANTCOLONY_TOKEN", "synthetic-secret")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{args}");
        assert!(out.stdout.is_empty());
        let err: serde_json::Value = serde_json::from_slice(&out.stderr).unwrap();
        assert_eq!(err["code"], "invalid_input");
        assert!(!err.to_string().contains("private-text"));
    }
}

#[test]
fn noninteractive_auth_failure_precedes_network_access() {
    for args in [
        "groups --json --non-interactive",
        "agents",
        "invitations",
        "group create new-group --key k",
        "session issue new-group --agent a --key k",
        "resolve owner join --key k",
        "logout",
        "send g g info --target-kind group --body hello --key k",
        "send g t ack --target-kind task --task t --body hello --key k",
        "send g a answer --target-kind agent --task t --body hello --key k \
          --thread-id 3364244f-89a7-40ee-a5ed-56d52d9f77b3 --reply-to cc7f409f-e32d-4a00-8f09-b4d8f2f9469a",
        "resolve send_message pd-routing --key k",
        "resolve claim_item pd-routing t-42 item-1 --key k",
        "watch --once",
    ] {
        let output = cli(args).output().unwrap();
        assert_eq!(output.status.code(), Some(3), "{args}");
        let err: serde_json::Value = serde_json::from_slice(&output.stderr).unwrap();
        assert_eq!(err["code"], "authorization_required");
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn rejects_unsafe_origins_without_printing_credentials() {
    let output = cli("groups")
        .env("ANTCOLONY_URL", "http://private:passphrase@example.org")
        .env("ANTCOLONY_TOKEN", "synthetic-secret")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(!stderr.contains("synthetic-secret") && !stderr.contains("passphrase"));
    assert!(output.stdout.is_empty());
}

#[test]
fn refuses_plaintext_login_and_mixed_credential_sources() {
    for args in [
        "login --device d --token private-value",
        "login --device d --proof private-value",
        "login --device d --proof-file /missing",
        "agents",
        "--agent a inbox g",
        "--server http://127.0.0.1 groups",
    ] {
        let output = cli(args)
            .env("ANTCOLONY_TOKEN", "private-value")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(output.stdout.is_empty());
        assert!(
            !String::from_utf8(output.stderr)
                .unwrap()
                .contains("private-value")
        );
    }
}
