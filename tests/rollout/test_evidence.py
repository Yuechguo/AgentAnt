"""The synthetic fixtures below exercise the schema, never real admission."""

from contextlib import redirect_stderr, redirect_stdout
from copy import deepcopy
from hashlib import sha256
import io
import json
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

from ops.rollout.__main__ import main
from ops.rollout.common import Invalid, digest, read, write_new
from ops.rollout.evidence import CHECKS, DEPENDENCIES, REVIEWS, ROLES, review, validate
from ops.rollout.observations import CALLS, TOOLS
from ops.rollout.release import calculate, collect, manifest, verify
from tests.rollout.examples import create, not_run, stage, tag


def cli(*args):
    out, err = io.StringIO(), io.StringIO()
    with redirect_stdout(out), redirect_stderr(err):
        status = main([str(v) for v in args])
    if err.getvalue():
        raise AssertionError("unsafe diagnostic channel")
    reply = json.loads(out.getvalue())
    if reply.get("admitted") is not False:
        raise AssertionError("tool cannot admit")
    return status, reply


def profiles():
    result = {k: {"runtime_id": tag("runtime:" + k), "version": "1.0",
                  "owner": tag(k), "model_grant_sha256": digest("model:" + k)} for k in "ab"}
    return {**result, "c_owner": tag("c")}


def observations(kind, doc):
    if kind == "G0":
        return {"profiles": profiles()}
    if kind in ("G1", "D34"):
        return {"baseline_sha256": digest("old binary")}
    if kind in ("D21", "1D"):
        return {"group": tag(kind)}
    if kind == "D36":
        return {
            "profiles": profiles(), "group": tag(kind),
            "machines": {k: tag("machine:" + k) for k in ("a", "b", "clean_a")},
            "calls": [{"actor": a, "step": step, "mode": "agent_json_non_interactive",
                       "exit": 0, "offset_ms": i, "request_id": tag(f"req-{i}"),
                       "object_id": tag("object:" + ref)} for i, (a, step, ref) in enumerate(CALLS)],
            "interventions": [{"role": "a", "reason": "select_identity", "offset_ms": 1}],
            "cited_git": tag("object:git"), "cited_summary": tag("object:summary"),
            "reply_to": tag("object:message"),
        }
    if kind == "D22":
        window = {"planned": 6000, "notified_10s": 5994, "commit_p95_ms": 299, "commit_p99_ms": 799,
                  "notify_p95_ms": 1999, "notify_p99_ms": 4999, "drain_ms": 60_000,
                  "rss_bytes": 100, "cpu_ms": 10}
        return {"originals": 10_000, "deliveries": 11_000, "replays": 1000, "missing": 0,
                "extra": 0, "duplicate": 0, "event_gap_ms": 60_000,
                "normal": window, "mixed": [dict(window) for _ in range(12)]}
    if kind == "D23":
        return {"rto_ms": dict.fromkeys(("before_commit", "after_commit_no_reply", "accepted"), 300_000),
                "lost": 0, "unresolved": 0, "model_outbound": 0, "site_restore_ms": 1000,
                "site_budget_ms": 1000}
    if kind == "D24":
        sample = {"class": "synthetic", "changed_ms": 10, "committed_ms": 300_010,
                  "audience_sha256": digest("a+b"), "withdrawal_contact": tag("removal"),
                  "valid_until_ms": 2_000_000_000_000,
                  "denied_ms": 300_011, "cleaned_ms": 1_200_010}
        return {
            "git": {**sample, "authorization": "inherit", "owner": tag("git_owner"),
                    "approval_sha256": digest("git sample"), "manifest_sha256": digest("git manifest")},
            "site": {**sample, "authorization": "approved_snapshot", "owner": tag("site_owner"),
                     "approval_sha256": digest("site sample"), "manifest_sha256": digest("site manifest")},
            "adapters": {a: digest(a) for a in "git site cli console notification objects catalog".split()},
        }
    if kind == "D25":
        return {"group": tag("1D"), "profiles": profiles(), "problem_approval_sha256": digest("case"),
                "setup_steps": 2, "failures": 0, "help": 0, "recover_ms": 42, "corrections": 1}
    if kind == "D26":
        return {
            "group": tag("1D"), "decision": "retain",
            "config_sha256": doc["artifacts"]["config"]["sha256"],
            "limits_sha256": doc["artifacts"]["limits"]["sha256"],
            "rollback_sha256": digest("previous"), "recovery_point_sha256": digest("restore"),
            "on_call": [{"primary": tag("call"), "backup": tag("backup"), "start_ms": 1,
                         "end_ms": 2_000_000_000_000, "escalation_sha256": digest("escalation")}],
            "risks": [],
        }
    if kind == "R08-mcp":
        clients = {k: {"client_id": tag("client" + k), "version": "1.1",
                       "protocol_sha256": digest("protocol:" + k),
                       "tool_tests": {t: digest(k + t) for t in TOOLS}} for k in "ab"}
        return {"sdk_version": "1.2", "clients": clients}
    if kind.startswith("R08-"):
        return {"route": kind[4:], "pre10_sha256": digest("PRE10"), "protocol_sha256": digest("http"),
                "approved_endpoint_sha256": digest("fixture endpoint")}
    return {}


def records(doc):
    by_kind = {}
    for index, kind in enumerate(CHECKS):
        r = not_run(doc, kind)
        r.update(started_ms=r["started_ms"] + index * 20_000_000, duration_ms=8_000_000,
                 result="observed", run_id=tag("run:" + kind), evidence_sha256=digest("record:" + kind),
                 detail=observations(kind, doc), follow_up=None)
        for c in r["checks"].values():
            c["actual"] = "met"
        r["prerequisites"] = {k: digest(by_kind[k]) for k in DEPENDENCIES.get(kind, "").split()}
        r["signoffs"] = {k: {"by": tag(k), "approval_sha256": digest(kind + ":" + k)}
                         for k in ROLES.get(kind, "P U").split()}
        by_kind[kind] = r
    return by_kind


class Release(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.doc = stage(self.root)

    def test_artifacts_include_binary_bytes_and_mixed_commit_rejected(self):
        cli_binary = self.root / "artifacts/ant-x86_64-unknown-linux-gnu"
        entry = self.doc["artifacts"][cli_binary.name]
        self.assertEqual(entry["sha256"], sha256(cli_binary.read_bytes()).hexdigest())
        spec = self.doc["build"]
        spec["packages"]["proxy"]["commit"] = digest("other")[:40]
        (self.root / "build.json").write_text(json.dumps(spec))
        with self.assertRaisesRegex(Invalid, "mixed_build"):
            manifest(self.root)

    def test_missing_extra_empty_and_redirected_files(self):
        f = self.root / "artifacts/config"
        f.unlink()
        with self.assertRaises(Invalid):
            calculate(self.root)
        f.touch()
        with self.assertRaises(Invalid):
            calculate(self.root)
        f.unlink()
        f.symlink_to(self.root / "build.json")
        self.assertEqual(cli("manifest", self.root)[0], 2)
        f.unlink()
        f.write_bytes(b"safe")
        (f.parent / "other").write_bytes(b"unused")
        with self.assertRaises(Invalid):
            calculate(self.root)

    def test_rehash_config_after_collection(self):
        manifest(self.root)
        head = collect(self.root, not_run(self.doc))
        (self.root / "artifacts/config").write_bytes(b"change")
        with self.assertRaisesRegex(Invalid, "candidate_changed"):
            verify(self.root, head)
        self.assertEqual(cli("review", "clients", self.root)[0], 2)

    def test_negative_evidence_preserved_and_pinned_head_detects_truncation(self):
        manifest(self.root)
        entry = not_run(self.doc)
        head = collect(self.root, entry)
        with self.assertRaises(Invalid):
            collect(self.root, entry)
        second = collect(self.root, not_run(self.doc, "D21"))
        self.assertEqual(verify(self.root, second)[1][0], entry)
        (self.root / "runs/00000002.json").unlink()
        with self.assertRaisesRegex(Invalid, "chain_head_mismatch"):
            verify(self.root, second)
        with self.assertRaisesRegex(Invalid, "chain_head_mismatch"):
            collect(self.root, not_run(self.doc, "D24"), second)
        self.assertEqual(verify(self.root, head)[2], head)
        path = self.root / "runs/00000001.json"
        changed = read(path)
        changed["report"]["result"] = "observed"
        path.write_text(json.dumps(changed))
        with self.assertRaisesRegex(Invalid, "chain_changed"):
            verify(self.root)

    def test_strict_sanitisation_no_echo_even_invalid_cli(self):
        manifest(self.root)
        secret = "SYNTHETIC_NOT_FOR_LOGGING"
        path = self.root / secret
        for data in (json.dumps({**not_run(self.doc), "body": secret}), '{"x":1,"x":2}',
                     '{"x":NaN}', '{"x":1.5}', "bad " + secret):
            path.write_text(data)
            status, reply = cli("collect", self.root, path)
            self.assertEqual(status, 2)
            self.assertNotIn(secret, json.dumps(reply))
        self.assertNotIn(secret, str(cli("review", secret, self.root)))
        self.assertEqual(list((self.root / "runs").iterdir()), [])

    def test_cli_examples_and_environment_cannot_approve(self):
        folder = self.root / "demo"
        create(folder)
        release = folder / "release"
        self.assertEqual(cli("manifest", release)[0], 0)
        status, entry = cli("collect", release, folder / "D36-not-run.json")
        self.assertEqual(status, 1)
        args = ("--head", entry["head_sha256"])
        self.assertEqual(cli("verify", release, *args)[1]["negative_runs"], 1)
        with patch.dict(os.environ, {"APPROVED": "1", "REAL": "1"}):
            status, blocked = cli("review", "clients", release, *args)
        self.assertEqual(status, 1)
        self.assertIn("unverified:D36", blocked["problems"])
        self.assertIn("missing:D21", blocked["problems"])
        self.assertEqual(cli("review", "clients")[0], 2)
        self.assertIn("T27", cli("requirements", "D36")[1]["checks"])
        data = folder / "comparison.json"
        for cmd in ("switch", "migrate"):
            for suffix in ("", "-back"):
                self.assertEqual(cli(cmd, data, folder / (cmd + suffix + ".json"))[0], 0)
        self.assertEqual(cli("compare", data)[0], 0)
        self.assertEqual(cli("advance", data, folder / "batch.json", folder / "batches")[0], 0)

    def test_only_successful_simulations_export_sanitised_state_once(self):
        folder = self.root / "snapshots"
        create(folder)
        for name, endpoint in (("migrate", "legacy"), ("switch", "catalog")):
            result = folder / f"{name}-state.json"
            case = folder / f"{name}-back.json"
            args = (name, folder / "comparison.json", case, "--snapshot", result)
            status, report = cli(*args)
            self.assertEqual(status, 0)
            snapshot = read(result)
            self.assertEqual(snapshot["state"]["endpoint"], endpoint)
            self.assertEqual(digest(snapshot["state"]), report["active_sha256"])
            self.assertEqual(cli(*args)[0], 2)
            bad = read(case)
            bad["rollback"]["current_acl"] = False
            case.write_text(json.dumps(bad))
            destination = folder / "rejected.json"
            self.assertEqual(cli(*args[:-1], destination)[0], 1)
            self.assertFalse(destination.exists())


class Gates(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        with tempfile.TemporaryDirectory() as temp:
            cls.doc = stage(Path(temp))

    def setUp(self):
        clock = patch("ops.rollout.evidence.time_ns", return_value=1_800_000_000_000_000_000)
        clock.start()
        self.addCleanup(clock.stop)
        self.r = records(self.doc)

    def check(self, target):
        for r in self.r.values():
            validate(r, self.doc)
        return review(target, self.doc, list(self.r.values()), digest("head"), digest("head"))

    def test_complete_simulation_never_admits(self):
        for target in REVIEWS:
            with self.subTest(target=target):
                result = self.check(target)
                self.assertEqual(result["problems"], ["synthetic"])
                self.assertFalse(result["admitted"])
        checks = set().union(*(v["checks"] for k, v in self.r.items() if not k.startswith("R08")))
        mandatory = {f"T{n:02}" for n in [*range(1, 8), *range(9, 13), *range(18, 28)]}
        self.assertFalse((mandatory | {"T14_off"}) - checks)

    def test_external_claim_alone_still_requires_independent_review(self):
        # Even all the metadata fields plus an untrusted change in provenance
        # cannot turn the R08 endpoint into a live tool or an approval.
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            stage(root)
            build = read(root / "build.json")
            build["origin"] = "external_record"
            (root / "build.json").write_text(json.dumps(build))
            doc = manifest(root)
            r = records(doc)["R08-mcp"]
            r["origin"] = "external_record"
            write_new(root / "report.json", r)
            with self.assertRaisesRegex(Invalid, "prior_head_required"):
                collect(root, r)
            status, archived = cli("collect", root, root / "report.json", "--head", doc["candidate_sha256"])
            self.assertEqual(status, 0)
            head = archived["head_sha256"]
            status, summary = cli("review", "r08-mcp", root, "--head", head)
            self.assertEqual(status, 3)
            self.assertEqual(summary["status"], "external_verification_required")
            self.assertEqual(cli("review", "r08-mcp", root)[0], 1)

    def test_wrong_build_policy_or_self_signoff(self):
        for key, value in (("policy_rev", 99), ("candidate_sha256", digest("unmatched")),
                           ("reviewer", tag("operator")), ("operator", tag("a")),
                           ("duration_ms", True), ("signoffs", {}), ("origin", "external_record")):
            with self.subTest(key=key), self.assertRaises(Invalid):
                validate({**self.r["D25"], key: value}, self.doc)

    def test_runtime_pair_calls_and_interventions(self):
        for mutate in (
            lambda d: d["machines"].update(clean_a=d["machines"]["a"]),
            lambda d: d["profiles"]["a"].update(runtime_id=d["profiles"]["b"]["runtime_id"]),
            lambda d: d["calls"][0].update(mode="manual"),
            lambda d: d["calls"].pop(),
            lambda d: d["calls"][-1].update(object_id=tag("different")),
            lambda d: d["calls"][1].update(argv=["private-text"]),
            lambda d: d.update(cited_git=tag("wrong version")),
            lambda d: d["interventions"][0].update(reason="paste_id"),
        ):
            r = deepcopy(self.r["D36"])
            mutate(r["detail"])
            with self.assertRaises(Invalid):
                validate(r, self.doc)
        self.r["D36"]["detail"]["group"] = self.r["D21"]["detail"]["group"]
        self.assertIn("reused_group", self.check("clients")["problems"])

    def test_sources_load_failover_and_trial_boundaries(self):
        for kind, mutate in (
            ("D24", lambda d: d["git"].update(committed_ms=300_011)),
            ("D24", lambda d: d["site"].update(cleaned_ms=1_200_011)),
            ("D24", lambda d: d["site"].update(denied_ms=1_200_011)),
            ("D24", lambda d: d["site"].update(owner=tag("c"))),
            ("D24", lambda d: d["site"].update(valid_until_ms=1)),
            ("D24", lambda d: d["adapters"].pop("cli")),
            ("D24", lambda d: d["git"].update(authorization="approved_snapshot")),
            ("D22", lambda d: d["mixed"][-1].update(notified_10s=5993)),
            ("D22", lambda d: d["mixed"].pop()),
            ("D22", lambda d: d["normal"].update(commit_p95_ms=300)),
            ("D23", lambda d: d["rto_ms"].update(accepted=300_001)),
            ("D23", lambda d: d.update(model_outbound=1)),
            ("D26", lambda d: d["on_call"].pop()),
            ("D26", lambda d: d["on_call"][0].update(end_ms=1_900_000_000_000)),
            ("D26", lambda d: d.update(config_sha256=digest("other config"))),
            ("R08-mcp", lambda d: d["clients"]["a"]["tool_tests"].pop("mail_send")),
            ("R08-mcp", lambda d: d["clients"].pop("b")),
            ("R08-mcp", lambda d: d["clients"]["b"].update(client_id=d["clients"]["a"]["client_id"])),
            ("R08-a", lambda d: d.update(route="openai")),
        ):
            r = deepcopy(self.r[kind])
            mutate(r["detail"])
            with self.subTest(kind=kind), self.assertRaises(Invalid):
                validate(r, self.doc)

    def test_missing_and_changed_predecessors_stops_even_after_retest(self):
        self.r.pop("D36")
        result = self.check("admission")
        self.assertIn("missing:D36", result["problems"])
        self.assertIn("stale_basis:G2", result["problems"])
        self.r["D25"]["detail"]["group"] = tag("extra trial")
        self.r["D26"]["detail"]["decision"] = "rollback"
        results = self.check("decision")["problems"]
        self.assertIn("rollback_requested", results)
        self.assertIn("wrong_trial_group", results)
        previous = not_run(self.doc, "D22")
        previous["incidents"]["accepted_lost"] = 1
        previous["result"] = "failed"
        validate(previous, self.doc)
        reports = [previous, *self.r.values()]
        results = review("admission", self.doc, reports, digest("h"), None)
        self.assertIn("stop_incident:D22", results["problems"])

    def test_expired_review_and_parallel_environment(self):
        self.r["D23"]["started_ms"] = self.r["D22"]["started_ms"]
        self.r["D21"]["expires_ms"] = self.r["D21"]["started_ms"] + 9_000_000
        issues = self.check("admission")["problems"]
        self.assertIn("overlapping_environment", issues)
        self.assertIn("invalid_time:D21", issues)
