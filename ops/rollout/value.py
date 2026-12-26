"""L01: two paired experiments. Only hashes of answers/references are inputs."""

from collections import Counter
from math import inf, isfinite
from statistics import median

from .common import choice, code, digest, fields, ids, number, require, rows, sha, unique


ENTRIES = ("console", "openagents")
BACKENDS = ("openviking", "tencentdb")
STEPS = ("connect", "send", "authorize", "handoff")
DEVIATIONS = "permission blind history native_dispatch duplicate_receipt"


def controls(data, question, entry, backend):
    """Commitment an independent run recorder must produce from its observed inputs."""
    return digest({
        "candidate": data["candidate_sha256"], "context": data["context"],
        "question": question["question_sha256"], "card": question["card_sha256"],
        "task": question["task_id"], "approval": question["approval_sha256"],
        "answer": question["answer_sha256"], "references": question["references"],
        "conditions": question["conditions"],
        "entry": entry, "backend": backend,
    })


def _refs(values, minimum=0):
    return set(unique(sha(v) for v in rows(values, minimum)))


def _measure(run, q, budget, fixed, ui):
    fields(run, "session_id started_ms controls_sha256 first_plan_ms attempts extra_tokens "
           "corrections accepted delivered deviations steps")
    code(run["session_id"])
    number(run["started_ms"], 1)
    require(run["controls_sha256"] == fixed, "confounded_comparison")
    difference = Counter(ids(run["accepted"]))
    difference.subtract(code(v) for v in rows(run["delivered"], 0))
    violations = sum(number(v) for v in fields(run["deviations"], DEVIATIONS).values())
    plan = run["first_plan_ms"]
    if plan is not None:
        number(plan, 1, budget)
    metrics = {
        "plan_ms": plan, "first_correct_ms": None, "answer": False, "evidence": False,
        "omissions": len(q["conditions"]), "corrections": number(run["corrections"]),
        "extra_tokens": number(run["extra_tokens"]), "violations": violations,
        "delivery_diff": sum(abs(n) for n in difference.values()),
    }
    for step, stats in fields(run["steps"], STEPS if ui else ()).items():
        fields(stats, "count elapsed_ms")
        metrics[step + "_steps"] = number(stats["count"], 1)
        metrics[step + "_ms"] = number(stats["elapsed_ms"], 1, budget)
    attempts = rows(run["attempts"], 0, 100)
    metrics["retries"] = max(0, len(attempts) - 1)
    last = 0
    for index, attempt in enumerate(attempts):
        fields(attempt, "at_ms answer_sha256 references conditions")
        last = number(attempt["at_ms"], last + 1, budget)
        answer = sha(attempt["answer_sha256"]) == q["answer_sha256"]
        evidence = _refs(attempt["references"]) == set(q["references"])
        omissions = len(set(q["conditions"]) - set(ids(attempt["conditions"], 0)))
        if index == 0:
            metrics.update(answer=answer, evidence=evidence, omissions=omissions)
        if (metrics["first_correct_ms"] is None and plan is not None and last >= plan
                and answer and evidence and not omissions):
            metrics["first_correct_ms"] = last
    return metrics


def _median(samples, key):
    # Keep unanswered cases in the denominator. JSON null is a censored median.
    value = median(inf if s[key] is None else s[key] for s in samples)
    return value if isfinite(value) else None


def _summarize(samples):
    n = len(samples)
    counts = {key: sum(s[key] for s in samples) for key in samples[0]
              if key not in ("plan_ms", "first_correct_ms")}
    return {
        **counts, "questions": n, "answer_rate": counts["answer"] / n,
        "evidence_rate": counts["evidence"] / n,
        "median_first_plan_ms": _median(samples, "plan_ms"),
        "median_first_correct_ms": _median(samples, "first_correct_ms"),
        "unresolved": sum(s["first_correct_ms"] is None for s in samples),
    }


def compare(data):
    fields(data, "origin candidate_sha256 g3_sha256 context entry ui_backend selected_backend "
           "upgrade_minutes questions")
    choice(data["origin"], ("synthetic", "external_record"))
    sha(data["candidate_sha256"])
    sha(data["g3_sha256"])
    context = fields(data["context"], "workspace trial_group proxy_sha256 model_sha256 git_commit scope_sha256 "
                     "policy_sha256 budget_ms")
    code(context["workspace"])
    code(context["trial_group"])
    code(context["git_commit"], 40)
    budget = number(context["budget_ms"], 1, 86_400_000)
    for k in ("proxy_sha256", "model_sha256", "scope_sha256", "policy_sha256"):
        sha(context[k])
    chosen = choice(data["selected_backend"], BACKENDS)
    entry = choice(data["entry"], ENTRIES)
    ui_backend = choice(data["ui_backend"], ("git", "catalog", *BACKENDS))
    for minutes in fields(data["upgrade_minutes"], ENTRIES).values():
        number(minutes)
    questions = rows(data["questions"], 1, 500)
    sessions, receipts, fingerprints, paired = [], [], [], []
    ui_end, memory_start = 0, inf
    arms = None
    for q in questions:
        fields(q, "question_sha256 card_sha256 task_id approval_sha256 answer_sha256 references "
               "conditions ui memory")
        fingerprints.append(sha(q["question_sha256"]))
        for key in ("card_sha256", "answer_sha256", "approval_sha256"):
            sha(q[key])
        code(q["task_id"])
        _refs(q["references"], 1)
        ids(q["conditions"], 0)
        fields(q["ui"], ENTRIES)
        require(type(q["memory"]) is dict, "missing_memory_arms")
        if arms is None:
            arms = set(q["memory"])
            require({"git", chosen} <= arms <= {"git", *BACKENDS}, "untested_backend")
        fields(q["memory"], arms)
        scores = {}
        for phase in ("ui", "memory"):
            for arm, run in q[phase].items():
                ui = phase == "ui"
                fixed = controls(data, q, arm if ui else entry, ui_backend if ui else arm)
                scores[arm] = _measure(run, q, budget, fixed, ui)
                sessions.append(run["session_id"])
                receipts.extend(run["accepted"])
                if ui:
                    ui_end = max(ui_end, run["started_ms"] + budget)
                else:
                    memory_start = min(memory_start, run["started_ms"])
        paired.append(scores)
    unique(fingerprints)
    unique(sessions)
    unique(receipts)
    require(ui_end <= memory_start, "workbench_must_run_first")
    summary = {k: _summarize([s[k] for s in paired]) for k in paired[0]}
    baseline, selected = summary["git"], summary[chosen]
    before, after = baseline["median_first_correct_ms"], selected["median_first_correct_ms"]
    issues = []
    if len(questions) < 20:
        issues.append("insufficient_questions")
    if any(s["violations"] or s["delivery_diff"] for s in summary.values()):
        issues.append("safety_or_delivery")
    if selected["evidence"] < baseline["evidence"]:
        issues.append("evidence_regressed")
    if before is None or after is None or 5 * after > 4 * before:
        issues.append("insufficient_time_gain")
    return {"origin": data["origin"], "admitted": False, "comparison_sha256": digest(data),
            "meets_threshold": not issues, "issues": issues, "selected_backend": chosen,
            "gain": None if before is None or after is None else (before - after) / before,
            "upgrade_minutes": data["upgrade_minutes"], "summary": summary, "paired": paired}
