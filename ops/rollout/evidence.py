"""Offline completeness checks. There is deliberately no approval authority here."""

from itertools import combinations
from time import time_ns

from .common import choice, code, digest, fields, number, require, sha, unique
from .observations import observe


INCIDENTS = ("unauthorized_body unauthorized_reference model_egress accepted_lost "
             "repeat_action double_claim read_after_revoke restore_widened")
R08 = ("short_grant tool_allow_deny stream_cancel mapped_errors no_body_logs "
       "no_extra_collection two_privileges")

# Each entry is an independent set of observations. Optional integrations are
# intentionally not dependencies of the internal trial.
CHECKS = {
    "G0": ("PRE01 PRE02 PRE03 PRE04 PRE05 PRE06 PRE07 PRE08 R01 R02 R03 R04 R05 R06 "
           "D01 D06 D27 D28 D31 D35"),
    "G1": "two_machines offline per_delivery isolation index_off task knowledge retained_builds",
    "D18": "T19 rollback reassignment unknown_effect",
    "D34": "T25 n_minus_one unknown_event backfill rollback reupgrade",
    "D21": "T01 T02 T05 T09 T11 T23 actual_service console_cli automation",
    "D36": ("T23 T27 real_runtimes original_models no_shared_disk no_history no_native_dispatch "
            "no_session_capture agent_only no_copied_ids_or_config handshake plan_claim "
            "targeted_card published_sources offline_recovery window_and_denominator "
            "clean_device bootstrap no_repeat c_status_only c_private_denied c_search_denied "
            "c_notifications_denied switch_group revoke rejoin multiple_choices expired plan_update"),
    "G2": "independent_D21 independent_D36",
    "D22": "T03 T04 T11 T21 T24 isolated_latency burst_import slow_reader mass_reconnect",
    "D23": ("T10 T14_off T18 T26 fenced independent_nodes synchronous single_writer refuse_async "
            "backup_restore replay_revocations reconcile_receipts index_off workbench_off worker_off"),
    "D24": ("T06 T07 T12 T20 T22 git_trace rename_delete late_import negative_case "
            "skill_read_only acl_before_import no_unapproved_fields no_raw_transfer "
            "site_expiry withdrawal online_recheck offline_denied next_request_denied "
            "inflight_denied old_index_denied cache_cleaned"),
    "1D": ("synthetic_login first_message verify_references revoke logout shutdown "
           "one_allowlisted_group model_off record_off history_import_off auto_answer_off"),
    "D25": "T01 T09 T23 T27 approved_problem independent_handoff isolation",
    "D26": "owners_handoff isolation ops_restore rollback_plan budgets monitored expand_before_backfill",
    "R08-mcp": R08 + " sdk_compatible reconnect notify_only",
    **{f"R08-{route}": R08 + " approved_http no_fallback no_replay"
       for route in ("openai", "a", "token-factory")},
}
ROLES = {
    "G0": "P V", "G1": "P V", "G2": "P V", "1D": "P V",
    "D18": "C", "D34": "V", "D21": "V", "D36": "a b c",
    "D22": "C", "D23": "V", "D24": "git_owner site_owner",
    "D25": "a b c", "D26": "a b c ops acceptance",
}
DEPENDENCIES = {
    "G1": "G0", "D18": "G1", "D34": "G1", "D21": "D18 D34", "D36": "D34",
    "G2": "D21 D36", "D22": "G2", "D23": "G2", "D24": "G2",
    "1D": "D22 D23 D24", "D25": "1D", "D26": "D25",
}
REVIEWS = {
    "clients": "D21 D36", "sources": "D24", "admission": "1D", "pilot": "D25",
    "decision": "D26", **{k.lower(): k for k in CHECKS if k.startswith("R08-")},
}


def end(report):
    return report["started_ms"] + report["duration_ms"]


def validate(r, doc):
    fields(r, "origin candidate_sha256 run_id kind environment sample_sha256 policy_rev "
           "started_ms duration_ms expires_ms operator reviewer evidence_id evidence_sha256 "
           "prerequisites checks incidents signoffs detail result follow_up")
    kind = choice(r["kind"], CHECKS)
    require(r["candidate_sha256"] == doc["candidate_sha256"]
            and r["origin"] == doc["build"]["origin"]
            and number(r["policy_rev"]) == doc["build"]["policy_rev"], "wrong_candidate")
    for key in ("run_id", "environment", "operator", "reviewer", "evidence_id"):
        code(r[key])
    unique([r["operator"], r["reviewer"]])
    sha(r["sample_sha256"])
    sha(r["evidence_sha256"])
    number(r["started_ms"], 1)
    number(r["duration_ms"], 1)
    number(r["expires_ms"], end(r) + 1)
    result = choice(r["result"], ("observed", "failed", "not_run"))
    incidents = fields(r["incidents"], INCIDENTS)
    stops = sum(number(v) for v in incidents.values())
    unmatched = []
    for key, check in fields(r["checks"], CHECKS[kind]).items():
        fields(check, "expected actual")
        require(check["expected"] == "met", "invalid_expectation")
        if choice(check["actual"], ("met", "missed", "not_run")) != check["expected"]:
            unmatched.append(key)
    if result != "observed":
        # Preserve negative evidence without requiring successful sign-off,
        # positive trace data or partially sanitised diagnostic output.
        require((stops or unmatched) and r["detail"] is None, "failure_summary_required")
        fields(r["signoffs"], "")
        fields(r["prerequisites"], "")
        follow = fields(r["follow_up"], "owner retest_ms")
        code(follow["owner"])
        number(follow["retest_ms"], end(r) + 1)
        return
    require(not unmatched and not stops and r["follow_up"] is None, "failed_observation")
    for value in fields(r["prerequisites"], DEPENDENCIES.get(kind, "")).values():
        sha(value)
    reviewers, refs = [], []
    for approval in fields(r["signoffs"], ROLES.get(kind, "P U")).values():
        fields(approval, "by approval_sha256")
        reviewers.append(code(approval["by"]))
        refs.append(sha(approval["approval_sha256"]))
    unique([r["operator"], *reviewers])
    unique(refs)
    observe(r, doc)


def _required(target):
    pending = REVIEWS[target].split()
    found = set()
    while pending:
        kind = pending.pop()
        if kind not in found:
            found.add(kind)
            pending.extend(DEPENDENCIES.get(kind, "").split())
    return found


def _cross_checks(current):
    issues = []
    details = {k: r["detail"] for k, r in current.items()}
    if "D34" in details and "G1" in details and details["G1"] != details["D34"]:
        issues.append("wrong_baseline")
    groups = [details[k]["group"] for k in ("D21", "D36", "1D") if k in details]
    if len(groups) != len(set(groups)):
        issues.append("reused_group")
    for key in ("D36", "D25"):
        if key in details and "G0" in details and details[key]["profiles"] != details["G0"]["profiles"]:
            issues.append("unapproved_runtime")
    for key in ("D25", "D26"):
        if key in details and "1D" in details and details[key]["group"] != details["1D"]["group"]:
            issues.append("wrong_trial_group")
    if "D26" in details:
        if details["D26"]["decision"] == "rollback":
            issues.append("rollback_requested")
        if "D25" in current and any(current["D26"]["signoffs"][k]["by"] !=
                                    current["D25"]["signoffs"][k]["by"] for k in ("a", "b", "c")):
            issues.append("wrong_trial_signers")
    for a, b in combinations([current[k] for k in ("D22", "D23", "D24") if k in current], 2):
        if (a["environment"] == b["environment"]
                and max(a["started_ms"], b["started_ms"]) < min(end(a), end(b))):
            issues.append("overlapping_environment")
    return issues


def review(target, doc, reports, head, pin):
    """Never return an executable release decision, even for a complete dossier."""
    needed = _required(target)
    now = time_ns() // 1_000_000
    current, problems = {}, set()
    if doc["build"]["origin"] != "external_record":
        problems.add("synthetic")
    if pin is None or sha(pin) != head:
        problems.add("unconfirmed_chain_head")
    for r in reports:
        k = r["kind"]
        if k not in needed:
            continue
        if any(r["incidents"].values()):
            problems.add("stop_incident:" + k)
        if k in current and r["started_ms"] < end(current[k]):
            problems.add("out_of_order_retest:" + k)
        current[k] = r
    for k in needed - current.keys():
        problems.add("missing:" + k)
    for k, r in current.items():
        if r["result"] != "observed":
            problems.add("unverified:" + k)
        if not end(r) <= now < r["expires_ms"]:
            problems.add("invalid_time:" + k)
        for dep, expected in r["prerequisites"].items():
            if dep not in current or digest(current[dep]) != expected or end(current[dep]) > r["started_ms"]:
                problems.add("stale_basis:" + k)
    observed = {k: r for k, r in current.items() if r["result"] == "observed"}
    problems.update(_cross_checks(observed))
    return {"status": "blocked" if problems else "external_verification_required",
            "admitted": False, "problems": sorted(problems), "head_sha256": head,
            "candidate_sha256": doc["candidate_sha256"], "runs": len(reports)}
