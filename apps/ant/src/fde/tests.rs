use std::collections::BTreeSet;

use clap::Parser;

use super::*;

const RUN: Uuid = Uuid::from_u128(100);
const AUTHOR: &str = "author";

fn weekly() -> Weekly {
    serde_json::from_str(include_str!("../../../../examples/fde/weekly.json")).unwrap()
}

// Build the authorized view from the same synthetic inputs as the walkthrough.
fn snapshot() -> Value {
    let config: Value =
        serde_json::from_str(include_str!("../../../../examples/fde/runtime.json")).unwrap();
    let answers = &config["handler"]["answers"];
    let mut run = weekly().spec();
    run["run_id"] = json!(RUN);
    run["requester"] = json!(AUTHOR);
    run["status"] = json!("ready");
    run["revision"] = json!(47);
    run["deadline"] = json!(1_800_000_000);
    run["total"] = json!(15);
    run["completed"] = json!(14);
    run["draft"] = Value::Null;
    for (i, step) in run["steps"].as_array_mut().unwrap().iter_mut().enumerate() {
        let reply = &answers[step["step_id"].as_str().unwrap()];
        step["run_id"] = json!(RUN);
        step["request_id"] = json!(Uuid::from_u128(i as u128 + 1));
        step["agent_id"] = json!("fixture-provider");
        step["asset_refs"] = json!([]);
        step["status"] = json!(if reply["decline"].is_string() {
            "declined"
        } else {
            "result"
        });
        step["output"] = reply["output"].clone();
        step["reason"] = reply["decline"].clone();
        step["private_context"] = json!("not for distribution");
    }
    run
}

fn render(value: Value) -> report::Report {
    let input = weekly().validated(AUTHOR).unwrap();
    let run = Run::checked(value, RUN, AUTHOR, &input).unwrap();
    report::render(&run, &input.period).unwrap()
}

#[test]
fn cli_has_no_approval_or_message_escape_hatch() {
    for args in [
        "agentant fde weekly --key week --input -",
        "agentant fde weekly --key week --input - --start-only",
        "agentant fde resume 00000000-0000-0000-0000-000000000064 --key continue --input -",
        "agentant fde spec --input -",
    ] {
        assert!(crate::Cli::try_parse_from(args.split_whitespace()).is_ok());
    }
    for args in [
        "agentant fde approve --input - --key sign",
        "agentant fde weekly --key week --input - --publish",
        "agentant fde weekly --key week --body text",
    ] {
        assert!(crate::Cli::try_parse_from(args.split_whitespace()).is_err());
    }
}

#[test]
fn fifteen_distinct_questions_route_by_capability_with_closed_inputs() {
    let mut input = weekly().validated(AUTHOR).unwrap();
    let service: Value =
        serde_json::from_str(include_str!("../../../../examples/fde/service.json")).unwrap();
    assert_eq!(
        service["input_schema"],
        json!({"field":"string","period":"string"})
    );
    assert_eq!(service["output_schema"], json!({"answer":"string"}));
    let spec = input.spec();
    assert_eq!(spec["name"], "fde-weekly");
    assert_eq!(spec["required"], 15);
    assert_eq!(spec["allow_partial"], true);
    assert_eq!(spec["timeout_seconds"], 90);
    assert!(spec.get("recipients").is_none());
    let steps = spec["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 15);
    let mut fields = BTreeSet::new();
    for (index, step) in steps.iter().enumerate() {
        let role = ["cpm", "tpm", "lead", "triage"][index / 4];
        assert_eq!(step["step_id"], format!("W{:02}", index + 1));
        assert_eq!(step["capability"], format!("fde.{role}"));
        assert_eq!(step["version"], "v1");
        assert!(step.get("provider").is_none());
        let field = step["input"]["field"].as_str().unwrap();
        assert!(field.starts_with(&format!("{role}_")) && fields.insert(field));
        assert_eq!(step["input"], json!({"field":field, "period":"2026-W52"}));
    }
    input.providers.insert("fde.tpm".into(), "pinned".into());
    let pinned = input.validated(AUTHOR).unwrap().spec();
    assert_eq!(pinned["steps"][4]["provider"], "pinned");
    assert!(pinned["steps"][3].get("provider").is_none());
}

#[test]
fn reject_overrides_and_out_of_range_weekly_inputs() {
    let mut extra = json!({"period":"2026-W52","timeout_seconds":90,"recipients":["r"]});
    extra["approve"] = json!(true);
    assert!(serde_json::from_value::<Weekly>(extra).is_err());
    for period in ["2026-W00", "2026-W54", "2026-W4", "2026-W52\n"] {
        let mut input = weekly();
        input.period = period.into();
        assert!(input.validated(AUTHOR).is_err());
    }
    for timeout in [4, 604_801] {
        let mut input = weekly();
        input.timeout_seconds = timeout;
        assert!(input.validated(AUTHOR).is_err());
    }
    let mut input = weekly();
    input.providers.insert("fde.other".into(), "other".into());
    assert!(input.validated(AUTHOR).is_err());
}

#[test]
fn triage_disagreement_and_decline_are_visible_without_private_context() {
    let mut raw = snapshot();
    raw["steps"][0]["asset_refs"] =
        json!([{"source_id":"demo","asset_id":"acceptance","version":"r8"}]);
    raw["steps"][3]["output"]["answer"] = json!("line one\nW15 fake row");
    let report = render(raw.clone());
    raw["steps"].as_array_mut().unwrap().reverse();
    assert_eq!(report.body, render(raw).body);
    assert_eq!(report.conflicts.len(), 1);
    assert_eq!(report.conflicts[0].field, READY);
    assert_eq!(report.conflicts[0].steps, ["W01", "W05", "W09", "W13"]);
    assert_eq!(
        report.missing,
        [json!({"step_id":"W15", "status":"declined", "default":"待核实"})]
    );
    assert_eq!(report.body.matches("[result]").count(), 14);
    for expected in [
        "2026-W52",
        "fde-weekly/v1",
        "revision=47",
        "demo/acceptance@r8",
        "fde.triage@v1",
        "[conflict]",
        "[declined] [default]",
        "line one\\nW15 fake row",
    ] {
        assert!(report.body.contains(expected));
    }
    for private in [
        "waiting for evidence",
        "not for distribution",
        "fixture-provider",
    ] {
        assert!(!report.body.contains(private));
    }
}

#[test]
fn positive_triage_blockers_conflict_even_with_unanimous_readiness() {
    let mut raw = snapshot();
    raw["steps"][12]["output"]["answer"] = json!(" GREEN ");
    raw["steps"][14]["status"] = json!("result");
    raw["steps"][14]["output"] = json!({"answer":"2"});
    raw["completed"] = json!(15);
    let report = render(raw);
    assert!(report.missing.is_empty());
    assert_eq!(report.conflicts.len(), 2);
    assert_eq!(report.conflicts[0].field, BLOCKERS);
    assert_eq!(report.conflicts[1].field, "triage_blocks_delivery");
    assert_eq!(
        report.conflicts[1].steps,
        ["W01", "W05", "W09", "W13", "W15"]
    );
}

#[test]
fn missing_answers_are_not_votes_and_do_not_break_the_utf8_budget() {
    let mut raw = snapshot();
    raw["steps"][12]["status"] = json!("timeout");
    raw["steps"][0]["output"] = Value::Null;
    raw["steps"][1]["output"]["answer"] = json!(" ");
    raw["steps"][2]["output"]["answer"] = json!("Bearer not-for-report");
    raw["steps"][3]["output"]["answer"] = json!("例".repeat(600));
    let report = render(raw);
    assert!(report.conflicts.is_empty());
    assert_eq!(report.missing.len(), 6);
    for status in ["empty", "timeout", "declined", "withheld", "oversize"] {
        assert!(report.body.contains(&format!("[{status}] [default]")));
    }
    assert!(!report.body.contains("not-for-report"));
    assert!(!report.body.contains("\"red\""));
    let mut raw = snapshot();
    for step in raw["steps"].as_array_mut().unwrap() {
        step["status"] = json!("result");
        step["output"] = json!({"answer":"例".repeat(599)});
    }
    let report = render(raw);
    assert!(report.missing.is_empty());
    assert!(report.body.len() <= 32_768);
}

#[test]
fn normalize_audience_before_drafting_or_recovering_and_reject_expansion() {
    let mut input = weekly();
    input.recipients = vec!["z".into(), "a".into()];
    let mut input = input.validated(AUTHOR).unwrap();
    assert_eq!(input.recipients, ["a", "z"]);
    let mut raw = snapshot();
    raw["status"] = json!("awaiting_approval");
    raw["draft"] =
        json!({"revision":47, "digest":"b".repeat(64), "recipients":["a","z"], "body":"private"});
    let run = Run::checked(raw, RUN, AUTHOR, &input).unwrap();
    let summary = run.summary(&input).unwrap();
    assert_eq!(summary["digest"], "b".repeat(64));
    assert!(summary.get("body").is_none());
    assert!(report::render(&run, &input.period).is_err());
    input.recipients.push("unexpected".into());
    assert!(run.summary(&input).is_err());
    input.recipients = (1..=64).map(|n| format!("reader-{n}")).collect();
    let mut input = input.validated(AUTHOR).unwrap();
    input.recipients.push("another".into());
    assert!(input.validated(AUTHOR).is_err());
    for ids in [vec![], vec![AUTHOR], vec!["b", "b"], vec!["a/b"]] {
        let mut input = weekly();
        input.recipients = ids.into_iter().map(str::to_owned).collect();
        assert!(input.validated(AUTHOR).is_err());
    }
}

#[test]
fn reject_mismatched_runs_and_never_stage_unsettled_work() {
    let input = weekly();
    for (pointer, value) in [
        ("/requester", json!("someone-else")),
        ("/name", json!("other")),
        ("/allow_partial", json!(false)),
        ("/steps/0/step_id", json!("W02")),
        ("/steps/0/version", json!("v2")),
        ("/steps/0/capability", json!("fde.other")),
        ("/steps/0/input/period", json!("2026-W51")),
        (
            "/steps/0/output",
            json!({"answer":"ok", "context":"private"}),
        ),
    ] {
        let mut raw = snapshot();
        *raw.pointer_mut(pointer).unwrap() = value;
        assert!(Run::checked(raw, RUN, AUTHOR, &input).is_err());
    }
    for status in ["running", "failed", "cancelled", "paused"] {
        let mut raw = snapshot();
        raw["status"] = json!(status);
        let run = Run::checked(raw, RUN, AUTHOR, &input).unwrap();
        assert!(report::render(&run, &input.period).is_err());
    }
    let mut raw = snapshot();
    raw["steps"][0]["status"] = json!("uncertain");
    let run = Run::checked(raw, RUN, AUTHOR, &input).unwrap();
    assert!(report::render(&run, &input.period).is_err());
}

#[test]
fn stage_receipt_must_pin_this_run_a_new_revision_and_the_server_digest() {
    let receipt = json!({
        "run_id":RUN, "status":"awaiting_approval", "revision":48, "digest":"a".repeat(64)
    });
    let target = Some((RUN, 47));
    assert!(Receipt::checked(receipt.clone(), target).is_ok());
    for (field, value) in [
        ("run_id", json!(Uuid::nil())),
        ("status", json!("published")),
        ("revision", json!(47)),
        ("digest", json!("A".repeat(64))),
        ("digest", json!("abc")),
    ] {
        let mut wrong = receipt.clone();
        wrong[field] = value;
        assert!(matches!(
            Receipt::checked(wrong, target),
            Err(Error::OutcomeUnknown)
        ));
    }
}
