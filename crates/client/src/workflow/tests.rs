use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpListener,
    sync::atomic::AtomicBool,
    thread,
    time::{Duration, Instant},
};

use ant_ports::{AgentConnector, Call};

use super::*;
use crate::ProxyConnector;

// No repository, database, environment credentials or service needed. Verify
// the public capability lookup and the two authentication scopes separately.
const CAPS: &str = "GET /ant/v1/capabilities";
const ME: &str = "GET /ant/v1/me/session";
const TASKS: &str = "GET /ant/v1/groups/g/tasks?mine=true&limit=50";
const SEND: &str = "POST /ant/v1/groups/g/messages";
const AGREE: &str = "POST /ant/v1/groups/g/tasks/t/agreements";

fn caps() -> Value {
    json!({"api_version":"1","min_client_version":"0.1.0","event_schema_versions":[1],
        "features":["direct_messages","inbox","tasks","bootstrap","receipts","pinned_references"]})
}

fn script(steps: Vec<(&'static str, Value)>) -> (Client, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let worker = thread::spawn(move || {
        for (route, response) in steps {
            let (socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(socket);
            let mut raw = String::new();
            while !raw.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut raw).unwrap(), 0);
            }
            assert!(raw.starts_with(&format!("{route} HTTP/")));
            let headers = raw.to_ascii_lowercase();
            assert_eq!(
                headers.contains("\r\nauthorization: bearer mock-session"),
                route != CAPS
            );
            assert_eq!(
                headers.contains("\r\nx-owner-authorization: bearer mock-owner"),
                route == AGREE
            );
            assert_eq!(
                headers.contains("\r\nidempotency-key: "),
                route.starts_with("POST ")
            );
            let size = headers
                .lines()
                .find_map(|line| line.strip_prefix("content-length: ")?.parse().ok())
                .unwrap_or(0);
            let mut body = vec![0; size];
            reader.read_exact(&mut body).unwrap();
            if !body.is_empty() {
                let payload: Value = serde_json::from_slice(&body).unwrap();
                assert!(!has_secret(&payload));
                if route == AGREE {
                    assert!(payload["decision"] == "AGREE" && payload.get("owner_id").is_none());
                }
            }
            let status = if route == SEND {
                "201 Created"
            } else {
                "200 OK"
            };
            let text = response.to_string();
            write!(reader.get_mut(), "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}", text.len()).unwrap();
        }
    });
    (Client::new(&url, Some("mock-session")).unwrap(), worker)
}

#[tokio::test]
async fn synchronous_port_uses_verified_identity_inside_an_async_caller() {
    let session = Uuid::new_v4();
    let view = Uuid::new_v4();
    let me = json!({"owner_id":"alice","agent_id":"agent-a","group_id":"g","workspace_id":"lab",
        "device_id":"desk","session_id":session,"membership_epoch":1,"policy_rev":2,"view_id":view});
    let listing = json!({"tasks":[{"task_id":"t"}],"next_cursor":null});
    let snapshot = json!({"task_id":"t","task":{"task_id":"t"},"cards":[],"skills":[],
        "pending":0,"unread":0,"view_id":view,"event_cursor":null,"policy_rev":2,"knowledge_available":true});
    let mut stale = snapshot.clone();
    stale["view_id"] = json!(Uuid::new_v4());
    let message = Uuid::new_v4();
    let accepted = json!({"message_id":message,"thread_id":Uuid::new_v4(),"status":"accepted"});
    let inbox = json!({"view_id":view,"next_cursor":null,"deliveries":[{
        "delivery_id":Uuid::new_v4(),"seq":1,"message_id":message,"thread_id":accepted["thread_id"],
        "type":"info","from_agent_id":"peer","body":"ok","reply_to":null}]});
    let (client, worker) = script(vec![
        (CAPS, caps()),
        (ME, me.clone()),
        (ME, me.clone()),
        (ME, me.clone()),
        (CAPS, caps()),
        (TASKS, listing.clone()),
        (ME, me.clone()),
        (SEND, accepted),
        (ME, me.clone()),
        ("GET /ant/v1/groups/g/inbox", inbox),
        (ME, me.clone()),
        (CAPS, caps()),
        (TASKS, listing.clone()),
        (CAPS, caps()),
        ("POST /ant/v1/groups/g/context/bootstrap", snapshot),
        (ME, me),
        (CAPS, caps()),
        (TASKS, listing),
        (CAPS, caps()),
        ("POST /ant/v1/groups/g/context/bootstrap", stale),
    ]);
    let port = ProxyConnector::connect(client).await.unwrap();
    let call = Call {
        group_id: port.group(),
        subject: port.subject(),
        deadline: Instant::now() + Duration::from_secs(10),
        cancelled: &AtomicBool::new(false),
    };
    assert_eq!(port.subject(), session.to_string());
    assert_eq!(port.resolve(&call).unwrap().agent_id, "agent-a");
    assert_eq!(port.discover_work(&call).unwrap(), ["t"]);
    assert_eq!(
        port.send(&call, "peer", "mail", "ok").unwrap(),
        message.to_string()
    );
    let (deliveries, next) = port.receive(&call, "").unwrap();
    assert_eq!(deliveries[0].message_id, message.to_string());
    assert!(next.is_empty());
    let recovered = port.recover(&call, &port.view_id().to_string()).unwrap();
    assert!(serde_json::from_str::<Value>(&recovered).unwrap()["task_id"] == "t");
    assert_eq!(
        port.recover(&call, &port.view_id().to_string()),
        Err(ant_ports::Error::StaleBatch)
    );
    worker.join().unwrap();
}

#[tokio::test]
async fn duplicate_pins_or_conflicting_threads_cannot_yield_success() {
    let (client, worker) = script(vec![(
        SEND,
        json!({"status":"accepted","message_id":Uuid::new_v4(),"thread_id":Uuid::new_v4()}),
    )]);
    let mut mail: crate::SendMessage = serde_json::from_value(json!({
        "target":{"kind":"agent","id":"peer"},"type":"info","task_id":"t",
        "body":"ok","thread_id":Uuid::new_v4(),
        "context_refs":[{"id":"one","version":1},{"id":"one","version":1}]
    }))
    .unwrap();
    assert!(matches!(
        client.send_message("g", "k", &mail).await,
        Err(Error::InvalidInput(_))
    ));
    mail.context_refs.clear();
    assert!(matches!(
        client.send_message("g", "k", &mail).await,
        Err(Error::OutcomeUnknown)
    ));
    worker.join().unwrap();
}

#[tokio::test]
async fn proof_is_scoped_to_one_reviewed_request_and_never_echoed() {
    let receipt = json!({"topic_id":"window","plan_rev":"v1","status":"pending"});
    let mut unsafe_response = receipt.clone();
    unsafe_response["note"] = json!("Bearer mock-owner");
    let (agent, worker) = script(vec![
        (CAPS, caps()),
        (AGREE, receipt),
        (CAPS, caps()),
        (AGREE, unsafe_response),
    ]);
    let owner = agent.with_token("mock-owner").unwrap();
    let body =
        json!({"topic_id":"window","plan_rev":"v1","digest":"a".repeat(64),"decision":"AGREE"});
    let action = Change::Agree("t");
    assert!(matches!(
        agent.change("g", action, "k", Some(&body), None).await,
        Err(Error::OwnerRequired)
    ));
    assert!(matches!(
        agent.scoped(true, Some(&agent)),
        Err(Error::OwnerRequired)
    ));
    let another = Client::new("http://127.0.0.1:1", Some("mock-owner")).unwrap();
    assert!(matches!(
        agent.scoped(true, Some(&another)),
        Err(Error::OwnerRequired)
    ));
    assert!(agent.scoped(false, Some(&owner)).is_err());
    agent
        .change("g", action, "k", Some(&body), Some(&owner))
        .await
        .unwrap();
    assert!(matches!(
        agent
            .change("g", action, "k", Some(&body), Some(&owner))
            .await,
        Err(Error::OutcomeUnknown)
    ));
    worker.join().unwrap();
}
