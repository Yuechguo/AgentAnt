use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    thread,
};

use serde_json::{Value, json};

use super::*;

const CAPS: &str = include_str!("../../../contracts/examples/capabilities.json");
const SEND: &str = include_str!("../../../contracts/examples/send.json");
const SEND_TASK_PRIVATE: &str = include_str!("../../../contracts/examples/send_task_private.json");
const ACCEPTED: &str = include_str!("../../../contracts/examples/accepted.json");
const CLAIM: &str = include_str!("../../../contracts/examples/claim.json");
const CLAIMED: &str = include_str!("../../../contracts/examples/claimed.json");
const INBOX: &str = include_str!("../../../contracts/examples/inbox.json");
const EVENT: &str = include_str!("../../../contracts/examples/event.json");
const ERROR: &str = include_str!("../../../contracts/examples/error.json");

fn round_trip<T: DeserializeOwned + Serialize>(example: &str) {
    let expected: Value = serde_json::from_str(example).unwrap();
    let mut extended = expected.clone();
    extended["future_field"] = json!("ignored");
    let actual: T = serde_json::from_value(extended).unwrap();
    assert_eq!(json!(actual), expected);
}

#[test]
fn accepts_shared_examples_and_additive_fields() {
    round_trip::<Capabilities>(CAPS);
    round_trip::<SendMessage>(SEND);
    round_trip::<Receipt>(ACCEPTED);
    round_trip::<Claim>(CLAIM);
    round_trip::<Receipt>(CLAIMED);
    round_trip::<Inbox>(INBOX);
    round_trip::<Event>(EVENT);
    round_trip::<ServerError>(ERROR);
}

#[test]
fn shared_identity_examples_emit_only_the_public_metadata() {
    fn check<T: DeserializeOwned + Serialize>(example: &str) {
        let mut expected: Value = serde_json::from_str(example).unwrap();
        // The examples intentionally use non-bearer placeholders with spaces.
        if let Some(token) = expected.get_mut("token") {
            *token = json!("synthetic-example");
        }
        let actual: T = serde_json::from_value(expected.clone()).unwrap();
        expected.as_object_mut().unwrap().remove("token");
        assert_eq!(json!(actual), expected);
    }
    macro_rules! samples {
        ($ty:ty, $($name:literal),+) => {
            $(check::<$ty>(include_str!(concat!("../../../contracts/examples/", $name, ".json")));)+
        };
    }
    samples!(LoginReceipt, "logged_in", "login_replay", "logged_out");
    samples!(
        OwnerReceipt,
        "registered",
        "created",
        "invited",
        "joined",
        "issued",
        "session_replay",
        "revoked",
        "removed",
        "disabled"
    );
    samples!(Agents, "my_agents");
    samples!(Invitations, "my_invitations");
    samples!(OwnerGroups, "owner_groups");
    samples!(Groups, "session_groups");
    samples!(Resolution<OwnerReceipt>, "owner_resolution", "unknown");
}

#[tokio::test]
async fn enforces_origin_target_key_and_utf8_limits() {
    for url in [
        "http://example.org",
        "http://192.0.2.1",
        "https://u:p@host",
        "https://host/?x",
        "https://host/path",
        "https://host/path/..",
        "https://host/%2e%2e",
    ] {
        assert!(Client::new(url, None).is_err());
    }
    for url in [
        DEFAULT_URL,
        "http://localhost",
        "http://[::1]",
        "https://example.org",
    ] {
        assert!(Client::new(url, None).is_ok());
    }
    assert!(Client::new(DEFAULT_URL, Some("bad\nheader")).is_err());
    let client = Client::new(DEFAULT_URL, Some("synthetic")).unwrap();
    for bad in ["", ".", "..", "g/t", "%2e", "g?task", "a#b"] {
        assert!(client.endpoint(&["groups", bad, "inbox"]).is_err());
    }
    for bad in ["", "a b", "x\n", "a/b", &"k".repeat(129)] {
        assert!(client.post(&["messages"], bad, &()).is_err());
    }
    assert!(
        client
            .post(&["messages"], &"K._:-123".repeat(16), &())
            .is_ok()
    );

    let client = Client::new(DEFAULT_URL, None).unwrap();
    let mut msg: SendMessage = serde_json::from_str(SEND).unwrap();
    msg.body = "é".repeat(32768);
    assert!(matches!(
        client.send_message("g", "k", &msg).await,
        Err(Error::Authentication)
    ));
    msg.body.push('x');
    assert!(matches!(
        client.send_message("g", "k", &msg).await,
        Err(Error::InvalidInput(_))
    ));
}

// One loopback exchange; no proxy, server crates or persistent state.
fn reply(status: &str, headers: &str, body: &str) -> (Client, thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\n{headers}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let handle = thread::spawn(move || {
        let (socket, _) = listener.accept().unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(socket);
        let mut request = String::new();
        while !request.ends_with("\r\n\r\n") {
            assert_ne!(reader.read_line(&mut request).unwrap(), 0);
        }
        let size = request
            .to_ascii_lowercase()
            .lines()
            .find_map(|s| s.strip_prefix("content-length: ")?.parse().ok())
            .unwrap_or(0);
        let mut bytes = vec![0; size];
        reader.read_exact(&mut bytes).unwrap();
        reader.get_mut().write_all(response.as_bytes()).unwrap();
        request.push_str(std::str::from_utf8(&bytes).unwrap());
        request
    });
    (Client::new(&url, Some("synthetic")).unwrap(), handle)
}

#[tokio::test]
async fn omits_public_auth_rejects_redirects_and_drops_echoed_secrets() {
    let (client, request) = reply("200 OK", "Content-Type: application/json", CAPS);
    client.capabilities().await.unwrap();
    let wire = request.join().unwrap();
    assert!(wire.starts_with("GET /ant/v1/capabilities "));
    assert!(!wire.to_ascii_lowercase().contains("authorization"));

    let (client, request) = reply("307 Temporary Redirect", "Location: /login", "");
    assert!(matches!(client.groups().await, Err(Error::Protocol)));
    assert!(request.join().unwrap().contains("Bearer synthetic"));

    let rejected = ERROR.replace("This key", "Bearer synthetic");
    let (client, request) = reply("403 Forbidden", "Content-Type: application/json", &rejected);
    let err = client.groups().await.unwrap_err();
    assert!(!format!("{err:?} {err}").contains("synthetic"));
    request.join().unwrap();
}

#[tokio::test]
async fn unsupported_versions_require_resynchronization() {
    for (field, value) in [
        ("api_version", json!("2")),
        ("min_client_version", json!("0.10.0")),
        ("event_schema_versions", json!([2])),
    ] {
        let mut caps: Value = serde_json::from_str(CAPS).unwrap();
        caps[field] = value;
        let (client, request) = reply(
            "200 OK",
            "Content-Type: application/json",
            &caps.to_string(),
        );
        assert!(matches!(
            client.capabilities().await,
            Err(Error::ResyncRequired)
        ));
        request.join().unwrap();
    }
}

#[tokio::test]
async fn silent_peer_times_out_without_exposing_the_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let client = Client::new(&url, Some("synthetic-secret")).unwrap();
    let req = client
        .request(Method::GET, &["me", "groups"])
        .unwrap()
        .timeout(Duration::from_millis(50));
    let err = client.checked(req, StatusCode::OK).await.unwrap_err();
    assert!(matches!(err, Error::Timeout));
    assert!(!format!("{err:?} {err}").contains("synthetic-secret"));
}

#[tokio::test]
async fn ambiguous_write_and_read_only_resolution_use_the_same_scope() {
    let (client, request) = reply("201 Created", "Content-Type: application/json", "{}");
    let message = serde_json::from_str(SEND).unwrap();
    assert!(matches!(
        client.send_message("pd-routing", "req:1", &message).await,
        Err(Error::OutcomeUnknown)
    ));
    let wire = request.join().unwrap();
    assert!(wire.starts_with("POST /ant/v1/groups/pd-routing/messages "));
    assert!(wire.to_ascii_lowercase().contains("idempotency-key: req:1"));

    let body = format!(r#"{{"status":"committed","result":{ACCEPTED}}}"#);
    let (client, request) = reply("200 OK", "Content-Type: application/json", &body);
    let op = Operation::SendMessage {
        group_id: "pd-routing",
    };
    assert!(matches!(
        client.resolve(op, "req:1").await,
        Ok(Resolution::Committed { .. })
    ));
    let wire = request.join().unwrap();
    assert!(wire.starts_with("POST /ant/v1/operations/resolve "));
    assert!(wire.to_ascii_lowercase().contains("idempotency-key: req:1"));
    let (_, payload) = wire.split_once("\r\n\r\n").unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(payload).unwrap(),
        json!({"operation":"send_message","group_id":"pd-routing"})
    );
}

#[tokio::test]
async fn a_claim_receipt_must_match_the_requested_item() {
    let (client, request) = reply("200 OK", "Content-Type: application/json", CLAIMED);
    let claim = serde_json::from_str(CLAIM).unwrap();
    let result = client
        .claim_item("pd-routing", "t-42", "item-2", "claim:1", &claim)
        .await;
    assert!(matches!(result, Err(Error::OutcomeUnknown)));
    let wire = request.join().unwrap();
    assert!(wire.starts_with("POST /ant/v1/groups/pd-routing/tasks/t-42/items/item-2/claim "));
}

fn exchange(status: &str, value: &Value) -> (Client, thread::JoinHandle<String>) {
    reply(status, "Content-Type: application/json", &value.to_string())
}

fn check_write(
    request: thread::JoinHandle<String>,
    route: &str,
    key: &str,
    expected: Option<Value>,
) {
    let wire = request.join().unwrap();
    assert!(wire.starts_with(route));
    let (headers, body) = wire.split_once("\r\n\r\n").unwrap();
    assert!(headers.contains("Bearer synthetic"));
    assert!(
        headers
            .to_ascii_lowercase()
            .contains(&format!("idempotency-key: {key}"))
    );
    if let Some(expected) = expected {
        assert_eq!(serde_json::from_str::<Value>(body).unwrap(), expected);
    } else {
        assert!(body.is_empty());
    }
}

#[tokio::test]
async fn messages_keep_the_explicit_target_and_only_supplied_fields() {
    for example in [
        SEND,
        SEND_TASK_PRIVATE,
        include_str!("../../../contracts/examples/send_group.json"),
        include_str!("../../../contracts/examples/send_task.json"),
        include_str!("../../../contracts/examples/send_thread.json"),
    ] {
        let message: SendMessage = serde_json::from_str(example).unwrap();
        let mut accepted: Value = serde_json::from_str(ACCEPTED).unwrap();
        if let Some(thread) = message.thread_id {
            accepted["thread_id"] = json!(thread);
        }
        let (client, request) = exchange("201 Created", &accepted);
        let result = client
            .send_message("pd-routing", "k", &message)
            .await
            .unwrap();
        assert_eq!(json!(result), accepted);
        check_write(
            request,
            "POST /ant/v1/groups/pd-routing/messages ",
            "k",
            Some(serde_json::from_str(example).unwrap()),
        );
    }
}

#[tokio::test]
async fn invalid_message_targets_fail_before_authentication() {
    let client = Client::new(DEFAULT_URL, None).unwrap();
    let mut message: SendMessage = serde_json::from_str(SEND).unwrap();
    for (target, task) in [
        (Target::Agent { id: "..".into() }, None),
        (Target::Agent { id: "a".into() }, Some("bad/task")),
        (Target::Group { id: "other".into() }, None),
        (Target::Group { id: "g".into() }, Some("t")),
        (Target::Task { id: ".".into() }, None),
        (Target::Task { id: "t".into() }, Some("other")),
    ] {
        message.target = target;
        message.task_id = task.map(String::from);
        assert!(matches!(
            client.send_message("g", "k", &message).await,
            Err(Error::InvalidInput(_))
        ));
    }
}

#[tokio::test]
async fn rejected_task_scope_is_not_retried_as_an_unscoped_message() {
    let message = serde_json::from_str(SEND_TASK_PRIVATE).unwrap();
    let (client, request) = exchange("400 Bad Request", &json!({}));
    assert!(matches!(
        client.send_message("pd-routing", "k", &message).await,
        Err(Error::Http { status: 400, .. })
    ));
    check_write(
        request,
        "POST /ant/v1/groups/pd-routing/messages ",
        "k",
        Some(serde_json::from_str(SEND_TASK_PRIVATE).unwrap()),
    );
}

#[tokio::test]
async fn inbox_preserves_legacy_and_task_mail_but_rejects_a_different_group() {
    for example in [
        INBOX,
        include_str!("../../../contracts/examples/inbox_task.json"),
    ] {
        let (client, request) = reply("200 OK", "Content-Type: application/json", example);
        let page = client.inbox("pd-routing", None).await.unwrap();
        assert_eq!(json!(page), serde_json::from_str::<Value>(example).unwrap());
        assert!(
            request
                .join()
                .unwrap()
                .starts_with("GET /ant/v1/groups/pd-routing/inbox ")
        );
    }
    let mut page: Value = serde_json::from_str(INBOX).unwrap();
    page["deliveries"][0]["target"] = json!({"kind":"group","id":"other"});
    let (client, request) = exchange("200 OK", &page);
    assert!(matches!(
        client.inbox("pd-routing", None).await,
        Err(Error::Protocol)
    ));
    request.join().unwrap();
}

#[tokio::test]
async fn owner_login_and_replay_are_typed_and_redacted() {
    let id = Uuid::new_v4();
    let metadata = json!({"status":"logged_in", "workspace_id":"lab", "owner_id":"a",
        "device_id":"desk", "login_id":id, "expires_at":2_000_000_000});
    let mut body = metadata.clone();
    body["token"] = json!("owner-private");
    for response in [&body, &metadata] {
        let (client, request) = exchange("201 Created", response);
        let receipt = client.login("desk", "signin").await.unwrap();
        assert!(!format!("{receipt:?}").contains("owner-private"));
        assert_eq!(json!(receipt), metadata);
        assert!(matches!(receipt, LoginReceipt::LoggedIn(g)
            if g.token() == response.get("token").and_then(Value::as_str)));
        check_write(
            request,
            "POST /ant/v1/logins ",
            "signin",
            Some(json!({"device_id":"desk"})),
        );
    }
    for (field, value) in [
        ("status", json!("issued")),
        ("device_id", json!("other")),
        ("owner_id", json!("..")),
        ("owner_id", json!("reflected-synthetic")),
        ("workspace_id", json!("owner-private")),
        ("login_id", json!("invalid")),
        ("expires_at", json!(-1)),
        ("expires_at", json!(u64::MAX)),
        ("unexpected", json!("unsafe")),
        ("token", Value::Null),
        ("token", json!("bad\nvalue")),
    ] {
        let mut response = body.clone();
        response[field] = value;
        let (client, request) = exchange("201 Created", &response);
        assert!(matches!(
            client.login("desk", "k").await,
            Err(Error::OutcomeUnknown)
        ));
        request.join().unwrap();
    }
    let (client, request) = exchange("200 OK", &json!({"status":"logged_out", "login_id":id}));
    client.logout(id, "bye").await.unwrap();
    check_write(
        request,
        &format!("DELETE /ant/v1/logins/{id} "),
        "bye",
        None,
    );
}

#[tokio::test]
async fn agent_session_grants_and_resolutions_cannot_substitute_other_actions_or_targets() {
    let id = Uuid::new_v4();
    let metadata = json!({"status":"issued","group_id":"g","agent_id":"a","device_id":"d",
        "membership_epoch":2,"session_id":id,"expires_at":2_000_000_000});
    let mut grant = metadata.clone();
    grant["token"] = json!("session-private");
    let target = json!({"group_id":"g","agent_id":"a","device_id":"d"});
    for response in [&grant, &metadata] {
        let (client, request) = exchange("201 Created", response);
        let receipt = client.issue_session("g", "a", "d", "start").await.unwrap();
        assert!(!format!("{receipt:?}").contains("session-private"));
        assert_eq!(json!(receipt), metadata);
        assert!(
            matches!(receipt, OwnerReceipt::Issued(g) if g.token().is_some() == response.get("token").is_some())
        );
        check_write(
            request,
            "POST /ant/v1/sessions ",
            "start",
            Some(target.clone()),
        );
    }
    let (client, request) = exchange("201 Created", &grant);
    assert!(matches!(
        client.issue_session("other", "a", "d", "start").await,
        Err(Error::OutcomeUnknown)
    ));
    request.join().unwrap();

    for result in [
        metadata.clone(),
        grant,
        json!({"status":"created","group_id":"g"}),
    ] {
        let body = json!({"status":"committed","result":result});
        let (client, request) = exchange("200 OK", &body);
        let answer = client
            .resolve_owner(OwnerAction::IssueSession, "start")
            .await;
        if result == metadata {
            assert_eq!(json!(answer.unwrap()), body);
        } else {
            assert!(matches!(answer, Err(Error::Protocol)));
        }
        check_write(
            request,
            "POST /ant/v1/operations/resolve ",
            "start",
            Some(json!({"operation":"owner","action":"issue_session"})),
        );
    }
    let (client, request) = exchange("200 OK", &json!({"status":"revoked","session_id":id}));
    client.revoke_session(id, "stop").await.unwrap();
    check_write(
        request,
        &format!("DELETE /ant/v1/sessions/{id} "),
        "stop",
        None,
    );
}

#[tokio::test]
async fn joining_is_explicit_and_invalid_ids_never_reach_the_service() {
    for invitation in [None, Some(Uuid::new_v4())] {
        let mut expected = json!({"agent_id":"a"});
        if let Some(id) = invitation {
            expected["invitation_id"] = json!(id);
        }
        let (client, request) = exchange(
            "201 Created",
            &json!({"status":"joined","group_id":"g","agent_id":"a","membership_epoch":1}),
        );
        client.join("g", "a", invitation, "accept").await.unwrap();
        check_write(
            request,
            "POST /ant/v1/groups/g/join ",
            "accept",
            Some(expected),
        );
    }
    let client = Client::new(DEFAULT_URL, None).unwrap();
    for result in [
        client.register_agent("..", "k").await,
        client.invite("g", "a/b", "k").await,
        client.remove_member("..", "u", "k").await,
        client.disable_agent("g", "%2e", "k").await,
        client.revoke_session(Uuid::new_v4(), "bad key").await,
    ] {
        assert!(matches!(result, Err(Error::InvalidInput(_))));
    }
}

#[tokio::test]
async fn owner_memberships_are_required_and_roles_cannot_be_guessed() {
    for body in [
        json!({"groups":[]}),
        json!({"groups":[],"memberships":[{"group_id":"g","role":"unknown"}]}),
        json!({"groups":[],"memberships":[],"token":"untrusted"}),
        json!({"groups":[{"group_id":"g","agent_id":"..","membership_epoch":1}],"memberships":[]}),
    ] {
        let (client, request) = exchange("200 OK", &body);
        assert!(matches!(client.owner_groups().await, Err(Error::Protocol)));
        assert!(
            request
                .join()
                .unwrap()
                .starts_with("GET /ant/v1/me/groups ")
        );
    }
}

fn frame(event: &Value) -> String {
    format!(
        ": ping\r\n\r\nid: {}\r\ndata: {event}\r\n\r\n",
        event["event_id"].as_str().unwrap()
    )
}

#[tokio::test]
async fn resumes_sse_without_exposing_extra_fields() {
    let mut event: Value = serde_json::from_str(EVENT).unwrap();
    event["extra"] = json!("not part of the notification");
    let (client, request) = reply("200 OK", "Content-Type: text/event-stream", &frame(&event));
    let last = Uuid::new_v4();
    let mut stream = client.watch(Some(last)).await.unwrap();
    assert_eq!(
        json!(stream.next_event().await.unwrap()),
        serde_json::from_str::<Value>(EVENT).unwrap()
    );
    let wire = request.join().unwrap();
    assert!(wire.starts_with("GET /ant/v1/events "));
    assert!(
        wire.to_ascii_lowercase()
            .contains(&format!("last-event-id: {last}"))
    );
}

#[test]
fn resync_is_terminal_without_emitting_or_advancing_a_cursor() {
    let mut decoder = events::Decoder::default();
    for b in b": draining\nretry: 750\n\n: heartbeat\n\n" {
        assert!(decoder.push(*b).unwrap().is_none());
    }
    let control = b": resync_required\r\nretry: 750\r\n\r\n";
    let result = control
        .iter()
        .try_for_each(|b| decoder.push(*b).map(|_| ()));
    assert!(matches!(result, Err(Error::ResyncRequired)));
    assert!(matches!(decoder.push(b'i'), Err(Error::ResyncRequired)));
}

#[test]
fn unknown_event_version_type_or_id_stops_incremental_processing() {
    let original: Value = serde_json::from_str(EVENT).unwrap();
    for invalid in [
        frame(&original).replace("inbox.updated", "new.critical.event"),
        frame(&original).replace("\"schema_version\":1", "\"schema_version\":2"),
        frame(&original).replace("id: ", "id: mismatch"),
        "x".repeat(65537),
    ] {
        let mut decoder = events::Decoder::default();
        let result = invalid
            .bytes()
            .try_for_each(|b| decoder.push(b).map(|_| ()));
        assert!(matches!(result, Err(Error::ResyncRequired)));
    }
}
