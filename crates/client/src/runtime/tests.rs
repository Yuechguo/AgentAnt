use super::*;

#[test]
fn closed_actions_never_carry_authority_or_command_fields() {
    for body in [
        json!({"action":"accept","owner_id":"other"}),
        json!({"action":"takeover","command":"do something"}),
        json!({"action":"uncertain","lease_epoch":0}),
        json!({"action":"progress","lease_epoch":1,"percent":100}),
        json!({"action":"decline","lease_epoch":1,"reason":"Bearer synthetic"}),
        json!({"action":"result","lease_epoch":1,"output":[1]}),
        json!({"action":"result","lease_epoch":1,"output":{"rows":[{"TOKEN":"synthetic"}]}}),
        json!({"action":"correction","output":{}}),
    ] {
        assert!(!serde_json::from_value::<Action>(body).is_ok_and(|a| a.validate().is_ok()));
    }
    let body = json!({"action":"result","lease_epoch":2,"output":{"answer":"yes"},
        "usage":{"tokens":3,"duration_ms":100,"cost_micros":2}});
    let action: Action = serde_json::from_value(body.clone()).unwrap();
    action.validate().unwrap();
    assert_eq!(json!(action), body);
}

#[test]
fn mint_replay_and_serialization_never_reveal_a_token() {
    let metadata = json!({"grant_id":Uuid::new_v4(),"service_id":Uuid::new_v4(),
        "expires_at":1234,"max_calls":2});
    let mut initial = metadata.clone();
    let token = format!("aart_{}", "0".repeat(64));
    initial["token"] = json!(token);
    let grant: Grant<GrantInfo> = serde_json::from_value(initial).unwrap();
    assert!(grant.token().is_some_and(grant_token));
    assert!(!grant_token("synthetic-session"));
    assert_eq!(json!(grant), metadata);
    assert!(!format!("{grant:?}").contains(&token));
    let mut status = metadata.clone();
    status["used_calls"] = json!(1);
    let row: GrantStatus = serde_json::from_value(status.clone()).unwrap();
    assert_eq!(json!(row), status);
    status["token"] = json!(token);
    assert!(serde_json::from_value::<GrantStatus>(status).is_err());
    let replay: Grant<GrantInfo> = serde_json::from_value(metadata).unwrap();
    assert!(replay.token().is_none());
}

#[test]
fn only_a_new_result_id_confirms_a_correction() {
    let previous = Uuid::new_v4();
    let action: Action = serde_json::from_value(json!({
        "action":"correction","previous_id":previous,"output":{"answer":"new"}
    }))
    .unwrap();
    let mut data = json!({"status":"result","request_id":Uuid::new_v4(),"result_id":previous});
    assert!(!action.accepts(&serde_json::from_value(data.clone()).unwrap()));
    data["result_id"] = json!(Uuid::new_v4());
    assert!(action.accepts(&serde_json::from_value(data).unwrap()));
}

#[tokio::test]
async fn owner_and_delegate_cannot_be_inferred_from_an_agent() {
    let agent = Client::new("http://127.0.0.1:1", Some("synthetic-session")).unwrap();
    let service = Uuid::new_v4();
    assert!(matches!(
        agent
            .delegated_runtime("g", service, "synthetic-grant")
            .await,
        Err(Error::Authentication)
    ));
    assert!(matches!(
        agent.runtime_grants("g", None).await,
        Err(Error::OwnerRequired)
    ));
    assert!(matches!(
        agent.runtime_revoke("g", service, "k", Some(&agent)).await,
        Err(Error::OwnerRequired)
    ));
    for (ttl_seconds, max_calls) in [(59, 1), (604_801, 1), (60, 0), (60, 1001)] {
        let policy = GrantPolicy {
            service_id: service,
            ttl_seconds,
            max_calls,
        };
        assert!(matches!(
            agent.runtime_grant("g", "k", policy, None).await,
            Err(Error::InvalidInput(_))
        ));
    }
}
