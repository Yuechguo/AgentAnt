"""Create an unapproved synthetic candidate and disposable L01–L04 examples."""

from copy import deepcopy
from pathlib import Path
import sys

from ops.rollout.common import digest, write_new
from ops.rollout.cutover import PROOFS, approved_scope
from ops.rollout.evidence import CHECKS, INCIDENTS
from ops.rollout.release import PACKAGES, calculate
from ops.rollout.snapshots import inventory, materialize, replay, revocations
from ops.rollout.value import DEVIATIONS, STEPS, controls


def tag(name):
    return digest("synthetic:" + name)[:32]


def stage(root):
    folder = root / "artifacts"
    folder.mkdir(mode=0o700, parents=True)
    target = "x86_64-unknown-linux-gnu"
    shared = {"commit": digest("synthetic commit")[:40], "version": "0.1.0", "api": 1}
    build = {
        **shared, "origin": "synthetic", "profile": "release", "config_rev": 1,
        "policy_rev": 7, "migration": 4, "server": target, "targets": [target],
        "workbench": "console", "memory": "catalog", "provenance_sha256": digest("demo"),
        "upstream": {"agent_ant": digest("fixture")[:40], "postgres": "16.16",
                     "workbench": "0.1.0", "memory": "0.1.0"},
        "packages": {},
    }
    for name in PACKAGES | {"ant-" + target, "collector-" + target}:
        build["packages"][name] = dict(shared)
        write_new(folder / name, {"synthetic_only": name})
    write_new(root / "build.json", build)
    return calculate(root)


def not_run(doc, kind="D36"):
    return {
        "origin": "synthetic", "candidate_sha256": doc["candidate_sha256"], "kind": kind,
        "run_id": tag(kind + ".absent"), "environment": tag("isolated"),
        "sample_sha256": digest("sample:" + kind), "policy_rev": doc["build"]["policy_rev"],
        "operator": tag("operator"), "reviewer": tag("reviewer"),
        "evidence_id": tag("archive:" + kind), "evidence_sha256": digest("not run:" + kind),
        "started_ms": 1_750_000_000_000, "duration_ms": 1, "expires_ms": 2_000_000_000_000,
        "prerequisites": {}, "signoffs": {}, "detail": None, "result": "not_run",
        "checks": {k: {"expected": "met", "actual": "not_run"} for k in CHECKS[kind].split()},
        "incidents": {k: 0 for k in INCIDENTS.split()},
        "follow_up": {"owner": tag("follow-up"), "retest_ms": 1_750_100_000_000},
    }


def comparison(candidate=None, optional=False):
    data = {
        "origin": "synthetic", "candidate_sha256": candidate or digest("synthetic build"),
        "g3_sha256": digest("simulation only"), "entry": "console", "ui_backend": "catalog",
        "selected_backend": "openviking", "upgrade_minutes": {"console": 5, "openagents": 10},
        "context": {"workspace": tag("workspace"), "trial_group": tag("1D"),
                    "proxy_sha256": digest("proxy"), "model_sha256": digest("model"),
                    "git_commit": digest("git")[:40], "scope_sha256": digest("corpus"),
                    "policy_sha256": digest("policy"), "budget_ms": 2000},
        "questions": [],
    }
    for i in range(20):
        q = {"task_id": tag(f"task{i}"), "question_sha256": digest(f"q{i}"),
             "answer_sha256": digest(f"answer{i}"), "card_sha256": digest(f"card{i}"),
             "approval_sha256": digest(f"fixture grant{i}"), "conditions": [tag(f"condition{i}")],
             "references": [digest(f"source+asset+version{i}")], "ui": {}, "memory": {}}
        timings = {"console": 12, "openagents": 13, "git": 10, "openviking": 8}
        if optional:
            timings["tencentdb"] = 9
        for arm, factor in timings.items():
            ui = arm in ("console", "openagents")
            entry, backend = (arm, "catalog") if ui else ("console", arm)
            key = f"{i}-{arm}"
            q["ui" if ui else "memory"][arm] = {
                "session_id": tag("session:" + key), "started_ms": (1000 if ui else 10000) + i,
                "controls_sha256": controls(data, q, entry, backend), "first_plan_ms": 100,
                "attempts": [{"at_ms": (100 + i) * factor, "answer_sha256": q["answer_sha256"],
                              "references": list(q["references"]), "conditions": list(q["conditions"])}],
                "extra_tokens": i, "corrections": 0, "accepted": [tag("msg:" + key)],
                "delivered": [tag("msg:" + key)], "deviations": dict.fromkeys(DEVIATIONS.split(), 0),
                "steps": {s: {"count": 2, "elapsed_ms": 50} for s in STEPS} if ui else {},
            }
        data["questions"].append(q)
    return data


def binding(name):
    return {"agent": tag(name), "epoch": {"a": 1, "b": 2, "c": 3}[name]}


def letter(n, sender, recipient, seq, state="queued"):
    return {"message": tag(f"letter{n}"), "thread": tag("thread"), "task": tag("task"),
            "sender": binding(sender), "sent_ms": 1000 + n, "origin": tag("legacy" if n <= 2 else "proxy"),
            "content_sha256": digest(f"synthetic mail{n}"), "deliveries": [{
                "delivery": tag(f"delivery{n}"), "recipient": binding(recipient), "seq": seq, "state": state,
            }]}


def pin(kind, version=1):
    return {"source": tag("git"), "asset": tag(kind), "kind": kind, "version": version,
            "content_sha256": digest(f"{kind}@{version}"), "locator_sha256": digest(f"ref{kind}@{version}"),
            "readers": [binding("a"), binding("b")]}


def fence(head, source):
    return {"head": head, "writers": [], "in_flight": 0, "snapshot_sha256": digest(source)}


def scenario(kind, data, rollback=False):
    source = {
        "workspace": tag("workspace"), "group": tag("group"), "owner": tag("owner"),
        "policy_rev": 7, "members": [{**binding(i), "owner": tag("owner-" + i)} for i in "abc"],
        "revoked": [],
    }
    if kind == "mail":
        old, new = "legacy", "proxy"
        source.update(
            plans=[{"task": tag("task"), "version": 4, "digest": digest("plan-4"),
                    "participants": [binding("a"), binding("b")]}],
            items=[{"task": tag("task"), "item": tag("item"), "plan_version": 4, "item_version": 2,
                    "assignment_epoch": 1, "assignee": binding("b"), "state": "claimed"}],
            history=[letter(1, "a", "b", 1), letter(2, "a", "b", 2, "done")],
        )
        events = [
            {"seq": 51, "op": "receipt", "payload": {
                "recipient": binding("b"), "delivery": tag("delivery1"), "state": "received"}},
            {"seq": 52, "op": "send", "payload": letter(3, "b", "a", 1)},
        ]
    else:
        old, new = "catalog", "openviking"
        source.update(pins=[pin(k) for k in ("method", "counterexample", "skill")],
                      withdrawn=[], mailbox_sha256=digest("unmodified mailbox"))
        events = [
            {"seq": 51, "op": "replace", "payload": {
                "asset": tag("method"), "version": 1, "replacement": pin("method", 2),
                "approval_sha256": digest("new version")}},
            {"seq": 52, "op": "withdraw", "payload": {
                "asset": tag("skill"), "version": 1, "replacement": None,
                "approval_sha256": digest("withdraw")}},
        ]
    events.append({"seq": 53, "op": "revoke", "payload": binding("b")})
    # Only these examples derive read-backs from the simulator. The tool requires
    # explicit read-backs; tests independently perturb each and check the result.
    staged = materialize(kind, source, new)
    current = replay(kind, source, 50, events)
    readback = materialize(kind, current, new)
    case = {
        "origin": "synthetic", "kind": kind, "comparison_sha256": digest(data),
        "old": old, "new": new, "head": 50, "writers": ["old"],
        "operator": tag("operator"), "reviewer": tag("reviewer"),
        "proofs": {k: digest("fixture:" + k) for k in PROOFS[kind].split()},
        "source": source, "oracle": deepcopy(inventory(kind, staged)),
        "freeze": fence(50, source), "staged": staged,
        "live": {"head": 53, "events": events, "events_sha256": digest(events),
                 "revocations_sha256": revocations(current),
                 "oracle": deepcopy(inventory(kind, readback)), "readback": readback},
        "rollback": {"freeze": fence(53, current), "current_acl": True,
                     "readback": materialize(kind, current, old)} if rollback else None,
    }
    case["approval"] = {"owner": source["owner"], "approval_sha256": digest("synthetic approval"),
                        "scope_sha256": approved_scope(case)}
    return case


def batch(data, previous=None):
    initial = previous is None
    previous = previous or digest(data)
    return {
        "origin": "synthetic", "previous_sha256": previous,
        "scope": {"workspace": tag("workspace"), "group": tag("group"),
                  "source_class": None if initial else "git"},
        "owner": tag("owner"), "reviewer": tag("reviewer"),
        "owner_approval_sha256": digest("synthetic scope:" + previous), "exit_plan_sha256": digest("exit"),
        "checkpoint": {"restore_sha256": digest("restore:" + previous),
                       "revoke_sha256": digest("revoke:" + previous),
                       "lost": 0, "recovery_ms": 300_000, "reconciled_ms": 300_000, "cleanup_ms": 900_000,
                       "next_denied": True, "inflight_denied": True, "restored_acl_equal": True},
        "current_backend": "catalog" if initial else data["selected_backend"],
        "current_mail": "legacy" if initial else "proxy",
        "index": scenario("index", data) if initial else None,
        "mail": scenario("mail", data) if initial else None,
    }


def create(folder):
    folder.mkdir(mode=0o700)
    doc = stage(folder / "release")
    write_new(folder / "D36-not-run.json", not_run(doc))
    data = comparison(doc["candidate_sha256"])
    write_new(folder / "comparison.json", data)
    for kind, cmd in (("mail", "migrate"), ("index", "switch")):
        for back in (False, True):
            write_new(folder / (cmd + ("-back" if back else "") + ".json"), scenario(kind, data, back))
    write_new(folder / "batch.json", batch(data))


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit("Expected a new local example directory")
    try:
        create(Path(sys.argv[1]))
    except (OSError, ValueError):
        sys.exit("Cannot create private synthetic examples")
