"""Check typed, pseudonymised observations, not commands or raw application logs."""

from .common import choice, code, fields, number, require, rows, sha, unique, version


# Ordered landmarks, not argv. Repeated labels must denote the same returned object.
CALLS = (
    ("a", "init", "agent_a"), ("b", "init", "agent_b"),
    ("a", "discover_recipient", "agent_b"), ("a", "create_task", "task"),
    ("b", "discover_task", "task"), ("a", "send", "message"), ("a", "retry", "message"),
    ("b", "offline_inbox", "message"), ("b", "received", "message"), ("b", "read", "message"),
    ("b", "search", "git"), ("b", "open_git", "git"), ("b", "open_summary", "summary"),
    ("b", "reply", "reply"), ("b", "done", "message"), ("b", "handoff", "card"),
    ("clean_a", "init", "agent_a"), ("clean_a", "status", "task"),
    ("clean_a", "resume", "card"), ("clean_a", "inbox", "reply"),
)
TOOLS = ("group_members mail_send mail_inbox mail_reply context_publish context_get "
         "context_request knowledge_search asset_read task_claim").split()


def profiles(value):
    fields(value, "a b c_owner")
    for side in ("a", "b"):
        client = fields(value[side], "runtime_id version owner model_grant_sha256")
        code(client["runtime_id"])
        version(client["version"])
        sha(client["model_grant_sha256"])
    unique([value["a"]["runtime_id"], value["b"]["runtime_id"]])
    unique([value["a"]["model_grant_sha256"], value["b"]["model_grant_sha256"]])
    unique(code(owner) for owner in (value["a"]["owner"], value["b"]["owner"], value["c_owner"]))


def _participants(detail, signatures):
    p = detail["profiles"]
    profiles(p)
    for side in ("a", "b", "c"):
        owner = p[side]["owner"] if side != "c" else p["c_owner"]
        require(signatures[side]["by"] == owner, "participant_not_owner")


def _clients(detail, report):
    fields(detail, "profiles group machines calls interventions cited_git cited_summary reply_to")
    code(detail["group"])
    _participants(detail, report["signoffs"])
    unique(code(v) for v in fields(detail["machines"], "a b clean_a").values())
    seen = {}
    requests = []
    elapsed = 0
    calls = rows(detail["calls"], len(CALLS), len(CALLS))
    for call, (actor, step, ref) in zip(calls, CALLS):
        fields(call, "actor step mode exit offset_ms request_id object_id")
        require(call["actor"] == actor and call["step"] == step
                and call["mode"] == "agent_json_non_interactive"
                and number(call["exit"]) == 0, "missing_agent_call")
        elapsed = number(call["offset_ms"], elapsed, report["duration_ms"])
        requests.append(code(call["request_id"]))
        found = code(call["object_id"])
        require(seen.setdefault(ref, found) == found, "call_object_mismatch")
    unique(requests)
    unique(seen.values())
    require((detail["cited_git"], detail["cited_summary"], detail["reply_to"]) ==
            (seen["git"], seen["summary"], seen["message"]), "wrong_reply_or_version")
    for item in rows(detail["interventions"], 0):
        fields(item, "role reason offset_ms")
        choice(item["role"], ("a", "b", "c", "approver"))
        choice(item["reason"], ("goal", "select_identity", "approval", "independent_review"))
        number(item["offset_ms"], 0, report["duration_ms"])


def _source(detail, report, doc):
    fields(detail, "git site adapters")
    for kind, authorization in (("git", "inherit"), ("site", "approved_snapshot")):
        sample = fields(detail[kind], "class authorization owner approval_sha256 manifest_sha256 "
                        "audience_sha256 withdrawal_contact valid_until_ms changed_ms committed_ms "
                        "denied_ms cleaned_ms")
        classes = ("synthetic",) if report["origin"] == "synthetic" else ("approved", "approved_redacted")
        choice(sample["class"], classes)
        require(sample["authorization"] == authorization
                and sample["owner"] == report["signoffs"][kind + "_owner"]["by"],
                "wrong_source_approval")
        sha(sample["approval_sha256"])
        sha(sample["manifest_sha256"])
        sha(sample["audience_sha256"])
        code(sample["withdrawal_contact"])
        number(sample["valid_until_ms"], report["started_ms"] + report["duration_ms"])
        # Offsets from start of this run. Online deny may precede platform reconciliation.
        changed = number(sample["changed_ms"])
        committed = number(sample["committed_ms"], changed)
        denied = number(sample["denied_ms"], changed if kind == "git" else committed)
        cleaned = number(sample["cleaned_ms"], committed)
        require(denied <= cleaned <= report["duration_ms"]
                and (kind != "git" or committed - changed <= 300_000)
                and cleaned - committed <= 900_000, "revocation_deadline")
    for field in ("manifest_sha256", "approval_sha256"):
        unique([detail["git"][field], detail["site"][field]])
    build = doc["build"]
    required = {"git", "site", "cli", "console", "notification", "objects", build["memory"], build["workbench"]}
    unique(sha(v) for v in fields(detail["adapters"], required).values())


def _load(detail, report):
    fields(detail, "originals deliveries replays missing extra duplicate event_gap_ms normal mixed")
    for name, expected in (("originals", 10000), ("deliveries", 11000), ("replays", 1000),
                           ("missing", 0), ("extra", 0), ("duplicate", 0)):
        require(number(detail[name]) == expected, "delivery_mismatch")
    number(detail["event_gap_ms"], 0, 60_000)
    number(report["duration_ms"], 7_200_000)
    for window in [detail["normal"], *rows(detail["mixed"], 12, 12)]:
        fields(window, "planned notified_10s commit_p95_ms commit_p99_ms notify_p95_ms "
               "notify_p99_ms drain_ms rss_bytes cpu_ms")
        require(number(window["planned"]) == 6000, "wrong_denominator")
        number(window["notified_10s"], 5994, 6000)
        number(window["commit_p99_ms"], number(window["commit_p95_ms"], 0, 299), 799)
        number(window["notify_p99_ms"], number(window["notify_p95_ms"], 0, 1999), 4999)
        number(window["drain_ms"], 0, 60_000)
        number(window["rss_bytes"], 1)
        number(window["cpu_ms"], 1)


def _decision(d, report, doc):
    fields(d, "group decision config_sha256 limits_sha256 rollback_sha256 recovery_point_sha256 "
           "on_call risks")
    code(d["group"])
    choice(d["decision"], ("retain", "extend_limited", "rollback"))
    for name in ("limits", "config"):
        require(d[name + "_sha256"] == doc["artifacts"][name]["sha256"], "configuration_changed")
    require(sha(d["rollback_sha256"]) != doc["candidate_sha256"], "invalid_rollback")
    sha(d["recovery_point_sha256"])
    start = report["started_ms"] + report["duration_ms"]
    covered = start
    for shift in rows(d["on_call"]):
        fields(shift, "primary backup start_ms end_ms escalation_sha256")
        unique([code(shift["primary"]), code(shift["backup"])])
        sha(shift["escalation_sha256"])
        number(shift["start_ms"], 1, covered)
        covered = number(shift["end_ms"], covered + 1)
    require(covered >= report["expires_ms"], "on_call_gap")
    for risk in rows(d["risks"], 0):
        fields(risk, "id owner retest_ms blocking")
        code(risk["id"])
        code(risk["owner"])
        number(risk["retest_ms"], start + 1)
        require(type(risk["blocking"]) is bool and
                (not risk["blocking"] or d["decision"] == "rollback"), "unresolved_blocker")


def observe(report, doc):
    kind, d = report["kind"], report["detail"]
    if kind == "G0":
        profiles(fields(d, "profiles")["profiles"])
    elif kind in ("G1", "D34"):
        require(sha(fields(d, "baseline_sha256")["baseline_sha256"]) != doc["candidate_sha256"],
                "missing_previous_build")
    elif kind in ("D21", "1D"):
        code(fields(d, "group")["group"])
    elif kind == "D36":
        _clients(d, report)
    elif kind == "D22":
        _load(d, report)
    elif kind == "D23":
        fields(d, "rto_ms lost unresolved model_outbound site_restore_ms site_budget_ms")
        for elapsed in fields(d["rto_ms"], "before_commit after_commit_no_reply accepted").values():
            number(elapsed, 1, 300_000)
        for key in ("lost", "unresolved", "model_outbound"):
            number(d[key], 0, 0)
        number(d["site_restore_ms"], 1, number(d["site_budget_ms"], 1))
    elif kind == "D24":
        _source(d, report, doc)
    elif kind == "D25":
        fields(d, "group profiles problem_approval_sha256 setup_steps failures help recover_ms corrections")
        code(d["group"])
        _participants(d, report["signoffs"])
        sha(d["problem_approval_sha256"])
        number(d["setup_steps"], 1)
        number(d["recover_ms"], 1, report["duration_ms"])
        for key in ("failures", "help", "corrections"):
            number(d[key])
    elif kind == "D26":
        _decision(d, report, doc)
    elif kind == "R08-mcp":
        fields(d, "sdk_version clients")
        version(d["sdk_version"])
        proofs, clients = [], []
        for client in fields(d["clients"], "a b").values():
            fields(client, "client_id version protocol_sha256 tool_tests")
            clients.append(code(client["client_id"]))
            version(client["version"])
            proofs.append(sha(client["protocol_sha256"]))
            proofs.extend(sha(v) for v in fields(client["tool_tests"], TOOLS).values())
        unique(clients)
        unique(proofs)
    elif kind.startswith("R08-"):
        fields(d, "route pre10_sha256 protocol_sha256 approved_endpoint_sha256")
        require(d["route"] == kind[4:], "wrong_route")
        for key in ("pre10_sha256", "protocol_sha256", "approved_endpoint_sha256"):
            sha(d[key])
    else:
        fields(d, "")
