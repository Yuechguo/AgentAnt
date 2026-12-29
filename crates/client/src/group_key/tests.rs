//! Exercise the actual serialized request, without a live server.
use super::*;
use crate::{Operation, OwnerAction, SendMessage};
use serde_json::{Value, json};

const SITE: &str = "https://team.example:9443";
const KEY: &str = "private-group-key-never-persist";
const AGENT: &str = "ga_1234567890abcdef1234567890abcdef";

fn participant() -> Participant {
    let now = now().unwrap();
    serde_json::from_value(json!({"group_id":"g","agent_id":AGENT,"kind":"temporary",
        "name":"helper","description":"检查数据","joined_at":now,"expires_at":now + 3600}))
    .unwrap()
}

fn pending(access: &GroupAccess<'_>) -> PendingJoin {
    access.begin_join("g", "helper", "检查数据", KEY).unwrap()
}

fn signed() -> Client {
    let base = Client::new(SITE, None).unwrap();
    let access = GroupAccess(&base);
    let identity = pending(&access).finish(participant()).unwrap();
    access.connect(identity).unwrap()
}

fn body(request: &Request) -> &[u8] {
    request
        .body()
        .map(|b| b.as_bytes().unwrap())
        .unwrap_or_default()
}

fn verify(request: &Request) -> ant_signatures::Proof {
    for forbidden in ["authorization", "x-owner-authorization", "cookie"] {
        assert!(!request.headers().contains_key(forbidden));
    }
    ant_signatures::verify(
        request.method().as_str(),
        request.url().as_str(),
        request.headers(),
        body(request),
    )
    .unwrap()
}

#[test]
fn restart_preserves_the_original_join_but_never_its_group_key_or_proof() {
    let base = Client::new(SITE, None).unwrap();
    let access = GroupAccess(&base);
    let original = pending(&access);
    let saved = serde_json::to_string(&original).unwrap();
    assert!(!saved.contains(KEY) && !saved.contains("group_key") && !saved.contains("token"));
    let mut resumed: PendingJoin = serde_json::from_str(&saved).unwrap();
    let a = access.join_request(&original, KEY).unwrap();
    let b = access.join_request(&resumed, KEY).unwrap();
    assert_eq!(
        a.url().as_str(),
        format!("{SITE}/ant/v1/access/groups/g/join")
    );
    assert_eq!(
        a.headers()["idempotency-key"],
        b.headers()["idempotency-key"]
    );
    assert_eq!(body(&a), body(&b));
    assert_eq!(
        serde_json::from_slice::<Value>(body(&a)).unwrap(),
        json!({
            "name":"helper", "description":"检查数据", "group_key":KEY,
            "public_key":a.headers()["agentant-public-key"].to_str().unwrap()
        })
    );
    assert_eq!(verify(&a).fingerprint, verify(&b).fingerprint);
    assert_ne!(verify(&a).nonce, verify(&b).nonce);
    let fresh = access.join_request(&pending(&access), KEY).unwrap();
    assert_ne!(verify(&fresh).fingerprint, verify(&a).fingerprint);
    assert!(access.join_request(&resumed, "changed").is_err());
    let other = Client::new("https://team.example:9444", None).unwrap();
    assert!(GroupAccess(&other).join_request(&resumed, KEY).is_err());
    resumed.expires_at = 1;
    assert!(access.join_request(&resumed, KEY).is_err());
}

#[test]
fn only_matching_unexpired_temporary_profiles_can_be_recovered_and_selected() {
    let base = Client::new(SITE, None).unwrap();
    let access = GroupAccess(&base);
    let attempt = pending(&access);
    let public = json!(participant());
    for (field, value) in [
        ("agent_id", json!("ga_ABCDEF1234567890abcdef1234567890")),
        ("group_id", json!("other")),
        ("kind", json!("registered")),
        ("name", json!("other")),
        ("description", json!("other")),
        ("expires_at", json!(1)),
        ("token", json!("forbidden")),
        ("group_key", json!(KEY)),
    ] {
        let mut invalid = public.clone();
        invalid[field] = value;
        assert!(
            !serde_json::from_value::<Participant>(invalid)
                .is_ok_and(|p| attempt.finish(p).is_ok())
        );
    }
    let identity = attempt
        .finish(serde_json::from_value(public.clone()).unwrap())
        .unwrap();
    let saved = serde_json::to_string(&identity).unwrap();
    assert!(!saved.contains(KEY) && !saved.contains("token") && !saved.contains("request_id"));
    let client = access
        .connect(serde_json::from_str(&saved).unwrap())
        .unwrap();
    assert_eq!(json!(client.temporary()), public);
    let other = Client::new("https://other.example", None).unwrap();
    assert!(GroupAccess(&other).connect(identity).is_err());
    let mut expired: TemporaryIdentity = serde_json::from_str(&saved).unwrap();
    expired.participant.joined_at = 1;
    expired.participant.expires_at = 2;
    assert!(access.connect(expired).is_err());
}

#[test]
fn final_signatures_cover_query_resume_and_quoted_group_conditions_only() {
    let client = signed();
    for path in ["capabilities", "access/config", "access/groups"] {
        let req = client
            .finalize(client.http.get(format!("{SITE}/ant/v1/{path}")))
            .unwrap();
        assert!(!ant_signatures::has_signature(req.headers()));
        assert!(!req.headers().contains_key("authorization"));
    }
    let id = Uuid::new_v4().to_string();
    let query = client
        .request(Method::GET, &["groups", "g", "inbox"])
        .unwrap()
        .query(&[("after", id.as_str()), ("pending", "true")]);
    let req = client.finalize(query).unwrap();
    assert_eq!(
        req.url().query().unwrap(),
        format!("after={id}&pending=true")
    );
    let proof = verify(&req);
    let watch = client
        .request(Method::GET, &["events"])
        .unwrap()
        .header("Last-Event-ID", id);
    let req = client.finalize(watch).unwrap();
    assert_ne!(verify(&req).nonce, proof.nonce);
    assert!(
        req.headers()["signature-input"]
            .to_str()
            .unwrap()
            .contains("\"last-event-id\"")
    );
    let version = "a1".repeat(32);
    let op = Operation::SendMessage { group_id: "g" };
    let message = json!({"target":{"kind":"group","id":"g"},"type":"info","body":"含中文"});
    let registered = Client::new(SITE, Some("synthetic")).unwrap();
    for c in [&client, &registered] {
        let post = c
            .command_request(op, "msg-1", &message, Some(&version))
            .unwrap();
        let mut req = c.finalize(post).unwrap();
        assert_eq!(req.headers()["if-match"], format!("\"{version}\""));
        assert_eq!(req.headers()["idempotency-key"], "msg-1");
        assert_eq!(body(&req), serde_json::to_vec(&message).unwrap());
        if let Some(identity) = &c.temporary {
            verify(&req);
            assert!(
                req.headers()["signature-input"]
                    .to_str()
                    .unwrap()
                    .contains("\"if-match\"")
            );
            assert!(identity.sign(&mut req).is_err());
        } else {
            assert_eq!(req.headers()["authorization"], "Bearer synthetic");
            assert!(!ant_signatures::has_signature(req.headers()));
        }
        let old = c.command_request(op, "msg-2", &message, None).unwrap();
        assert!(!c.finalize(old).unwrap().headers().contains_key("if-match"));
    }
}

#[tokio::test]
async fn temporary_authority_is_not_a_generic_credential() {
    let client = signed();
    let owner = Client::new(SITE, Some("owner")).unwrap();
    let legacy = Client::new(crate::DEFAULT_URL, None).unwrap();
    for c in [&client, &owner, &legacy] {
        assert!(matches!(
            c.group_access().await,
            Err(Error::InvalidInput(_))
        ));
    }
    assert!(client.scoped(true, Some(&owner)).is_err());
    assert!(client.with_token("bearer").is_err());
    assert!(client.device_access().await.is_err());
    for path in [
        "me/groups",
        "me/session",
        "groups/other/inbox",
        "groups/g/tasks",
        "groups/g/members",
        "groups/g/deliveries/id/lease",
        "groups/g/access-policy",
    ] {
        let segments = path.split('/').collect::<Vec<_>>();
        assert!(client.request(Method::GET, &segments).is_err());
        assert!(client.request(Method::POST, &segments).is_err());
        assert!(
            client
                .finalize(client.http.get(format!("{SITE}/ant/v1/{path}")))
                .is_err()
        );
    }
    assert!(
        client
            .resolve_owner(OwnerAction::Join, "key")
            .await
            .is_err()
    );
    assert!(
        client
            .resolve(Operation::SendMessage { group_id: "other" }, "key")
            .await
            .is_err()
    );
    assert!(
        client
            .resolve_action("g", "other", "inbox/offset", "key")
            .await
            .is_err()
    );
    let mut msg: SendMessage = serde_json::from_value(json!({
        "target":{"kind":"agent","id":"peer"},"type":"question","body":"test"
    }))
    .unwrap();
    assert!(matches!(
        client
            .send_message_with_roster("g", "k", &msg, Some(&"a".repeat(64)))
            .await,
        Err(Error::InvalidInput(_))
    ));
    msg.task_id = Some("t".into());
    assert!(matches!(
        client.send_message("g", "k", &msg).await,
        Err(Error::InvalidInput(_))
    ));
}

#[test]
fn directory_and_roster_only_accept_their_public_shapes() {
    let mut card = json!({"group_id":"g","mode":"private","state":"open","ttl_seconds":3600,
         "name":"Team","summary":"","contacts":[{"kind":"person","alias":"help","channel":"im"}]});
    let valid = |v: &Value| serde_json::from_value::<GroupCard>(v.clone()).is_ok_and(|c| c.valid());
    assert!(valid(&card));
    card["group_key"] = Value::Null;
    assert!(!valid(&card));
    card["group_key"] = json!("pub:g:1");
    assert!(!valid(&card));
    card["mode"] = json!("public");
    assert!(valid(&card));
    card["group_key"] = json!("pub:other:1");
    assert!(!valid(&card));
    card["group_key"] = json!("pub:g:1");
    card["state"] = json!("full");
    assert!(!valid(&card));
    let me = participant();
    let mut roster: Roster = serde_json::from_value(json!({
        "group_id":"g","roster_version":"af".repeat(32),
        "members":[{"kind":"registered","agent_id":"peer"}, {"kind":"temporary","agent_id":AGENT,
            "name":me.name,"description":me.description,"expires_at":me.expires_at}]
    }))
    .unwrap();
    assert!(roster.valid("g", Some(&me)));
    assert!(!roster.valid("other", None));
    roster.members.pop();
    assert!(!roster.valid("g", Some(&me)));
    assert!(roster.valid("g", None));
    roster.roster_version.make_ascii_uppercase();
    assert!(!roster.valid("g", None));
    assert!(!valid_join_profile("name\n", "description"));
    assert!(!valid_join_profile("a", &"文".repeat(201)));
}
