from copy import deepcopy
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from ops.rollout.advance import advance
from ops.rollout.common import Invalid, digest, read
from ops.rollout.cutover import Cutover, approved_scope
from ops.rollout.value import compare
from tests.rollout.examples import batch, binding, comparison, scenario, tag


class Value(unittest.TestCase):
    def setUp(self):
        self.data = comparison()

    def test_paired_gain_at_exact_boundary_unmeasured_is_not_ranked(self):
        result = compare(self.data)
        self.assertTrue(result["meets_threshold"])
        self.assertFalse(result["admitted"])
        self.assertEqual(result["gain"], 0.20)
        self.assertEqual(len(result["paired"]), 20)
        summary = result["summary"]
        self.assertEqual(summary.keys(), {"git", "openviking", "console", "openagents"})
        self.assertEqual(summary["git"]["median_first_correct_ms"], 1095)
        self.assertEqual(summary["openviking"]["median_first_correct_ms"], 876)
        self.assertEqual(summary["openviking"]["evidence_rate"], 1)
        self.assertEqual(summary["console"]["connect_steps"], 40)
        self.assertEqual(summary["openagents"]["handoff_ms"], 1000)
        self.assertEqual(summary["openagents"]["median_first_correct_ms"], 1423.5)
        self.assertIn("tencentdb", compare(comparison(optional=True))["summary"])

    def test_corrected_second_attempt_does_not_rewrite_first_answer(self):
        run = self.data["questions"][0]["memory"]["openviking"]
        first = run["attempts"][0]
        run["attempts"].append({**first, "at_ms": 900})
        first.update(answer_sha256=digest("wrong"), conditions=[], references=[digest("other commit")])
        result = compare(self.data)
        self.assertIn("evidence_regressed", result["issues"])
        summary = result["summary"]["openviking"]
        self.assertEqual(summary["answer_rate"], 0.95)
        self.assertEqual(summary["evidence_rate"], 0.95)
        self.assertEqual((summary["retries"], summary["omissions"]), (1, 1))
        self.assertEqual(result["paired"][0]["openviking"]["first_correct_ms"], 900)

    def test_missing_answers_and_insufficient_questions_not_dropped(self):
        for q in self.data["questions"][:10]:
            q["memory"]["openviking"].update(attempts=[], first_plan_ms=None)
        result = compare(self.data)
        self.assertFalse(result["meets_threshold"])
        self.assertIsNone(result["gain"])
        summary = result["summary"]["openviking"]
        self.assertEqual((summary["unresolved"], summary["evidence_rate"]), (10, 0.5))
        self.assertIsNone(summary["median_first_plan_ms"])
        self.data["questions"].pop()
        self.assertIn("insufficient_questions", compare(self.data)["issues"])

    def test_even_one_millisecond_or_one_safety_incident_matters(self):
        run = self.data["questions"][9]["memory"]["openviking"]
        run["attempts"][0]["at_ms"] += 1
        self.assertIn("insufficient_time_gain", compare(self.data)["issues"])
        run["attempts"][0]["at_ms"] -= 1
        ui = self.data["questions"][0]["ui"]["console"]
        for key in ui["deviations"]:
            ui["deviations"][key] = 1
            self.assertIn("safety_or_delivery", compare(self.data)["issues"])
            ui["deviations"][key] = 0
        run["delivered"] = [tag("same count, wrong receipt")]
        self.assertFalse(compare(self.data)["meets_threshold"])
        run["delivered"] = run["accepted"] * 2
        self.assertFalse(compare(self.data)["meets_threshold"])

    def test_comparison_controls_and_provenance_frozen(self):
        for mutate in (
            lambda d: d.update(selected_backend="tencentdb"),
            lambda d: d["context"].update(git_commit=digest("replacement")[:40]),
            lambda d: d["questions"].append(deepcopy(d["questions"][0])),
            lambda d: d["questions"][0].pop("approval_sha256"),
            lambda d: d["questions"][0].update(answer_sha256=digest("modified standard")),
            lambda d: d["questions"][0].update(references=[digest("other version")]),
            lambda d: d["questions"][-1]["memory"].pop("git"),
            lambda d: d["questions"][0]["memory"]["git"].update(started_ms=10),
            lambda d: d["questions"][0]["memory"]["git"].update(
                session_id=d["questions"][1]["memory"]["git"]["session_id"]),
            lambda d: d["questions"][0]["memory"]["git"]["attempts"][0].update(at_ms=2001),
        ):
            case = deepcopy(self.data)
            mutate(case)
            with self.assertRaises(Invalid):
                compare(case)


class Migration(unittest.TestCase):
    def setUp(self):
        self.data = comparison()

    def check_rejected(self, case, expected=None):
        result = Cutover(case["kind"]).run(case, self.data)
        self.assertIn(result["status"], ("refused", "read_only"))
        self.assertEqual(result["writer_trace"][-1], "off")
        self.assertIsNone(result["active_sha256"])
        if expected:
            self.assertEqual(result["issue"], expected)
        return result

    def test_mail_import_and_safe_rollback_replay_all_increments(self):
        case = scenario("mail", self.data)
        source = deepcopy(case["source"])
        run = Cutover("mail")
        self.assertEqual(run.run(case, self.data)["writer_trace"], ["old", "off", "new"])
        self.assertEqual(source, case["source"])
        self.assertEqual(len(run.old["messages"]), 2)
        self.assertEqual(len(run.new["messages"]), 3)
        self.assertEqual(run.old["unread"][tag("b")], 1)
        self.assertEqual(run.new["unread"], {tag("a"): 1, tag("b"): 0, tag("c"): 0})
        self.assertEqual(run.new["visible"][tag("c")], [])
        self.assertEqual(run.new["visible"][tag("b")], [])
        self.assertEqual(run.new["deliveries"][tag("delivery1")]["state"], "received")
        self.assertEqual(run.new["items"][tag("item")]["state"], "suspended")
        self.assertEqual(run.new["items"][tag("item")]["assignment_epoch"], 2)
        for key in ("import_notifications", "auto_actions", "cursors"):
            self.assertEqual(run.new[key], [])
        for message in source["history"]:
            projected = run.new["messages"][message["message"]]
            for key in ("origin", "sent_ms", "content_sha256", "sender"):
                self.assertEqual(projected[key], message[key])
        back = Cutover("mail")
        result = back.run(scenario("mail", self.data, True), self.data)
        self.assertEqual(result["writer_trace"], ["old", "off", "new", "off", "old"])
        self.assertEqual(back.old, {**run.new, "endpoint": "legacy"})
        with self.assertRaises(Invalid):
            back.run(case, self.data)

    def test_index_switch_and_rollback_revalidate_restricted_versions(self):
        for rollback in (True, False):
            case = scenario("index", self.data, rollback)
            run = Cutover("index")
            result = run.run(case, self.data)
            self.assertEqual(result["mail_writer"], "unchanged")
            self.assertEqual(result["status"], "rolled_back" if rollback else "switched")
            active = run.old if rollback else run.new
            self.assertEqual(active["index"][tag("method")]["version"], 2)
            self.assertIn(tag("counterexample"), active["index"])
            self.assertNotIn(tag("skill"), active["index"])
            self.assertEqual(active["searchable"][tag("b")], [])
            self.assertEqual(active["searchable"][tag("c")], [])
            self.assertNotIn("messages", active)
            self.assertEqual(run.old["mailbox_sha256"], run.new["mailbox_sha256"])
            if not rollback:
                self.assertEqual(run.old["index"][tag("method")]["version"], 1)

    def test_missing_preconditions_dual_writing_or_unfenced_rejected(self):
        for kind in ("mail", "index"):
            for mutate in (
                lambda c: c.update(origin="external_record"),
                lambda c: c.update(writers=["old", "new"]),
                lambda c: c["proofs"].pop("T17"),
                lambda c: c["approval"].update(owner=tag("stranger")),
                lambda c: c.update(comparison_sha256=digest("other")),
                lambda c: c["freeze"].update(in_flight=1),
                lambda c: c["freeze"].update(writers=["old"]),
                lambda c: c["freeze"].update(head=51),
                lambda c: c["freeze"].pop("snapshot_sha256"),
                lambda c: c["source"].update(group=tag("other")),
                lambda c: c["source"].update(session="extra private session"),
            ):
                case = scenario(kind, self.data)
                mutate(case)
                self.assertNotIn("new", self.check_rejected(case)["writer_trace"])
        self.data["questions"].pop()
        self.check_rejected(scenario("mail", self.data), "L01_required")

    def test_complete_mail_equality_not_just_counts(self):
        for mutate in (
            lambda s: s["members"][0].update(epoch=11),
            lambda s: s["deliveries"].pop(tag("delivery1")),
            lambda s: s["deliveries"][tag("delivery1")].update(recipient=binding("c")),
            lambda s: s["messages"].pop(tag("letter1")),
            lambda s: s["messages"][tag("letter1")].update(sent_ms=77),
            lambda s: s["unread"].update({tag("b"): 0}),
            lambda s: s["plans"][tag("task")].update(version=5),
            lambda s: s["items"][tag("item")].update(assignee=binding("c")),
            lambda s: s["accepted"].append(s["accepted"][0]),
            lambda s: s.update(cursors=["old"]),
            lambda s: s.update(auto_actions=[tag("unwanted")]),
            lambda s: s.update(import_notifications=[tag("unwanted")]),
        ):
            case = scenario("mail", self.data)
            mutate(case["staged"])
            self.check_rejected(case, "staging_mismatch")

    def test_internally_inconsistent_original_rejected_even_with_new_scope_hash(self):
        for mutate in (
            lambda c: c["source"]["history"].pop(),
            lambda c: c["source"]["history"][0]["deliveries"][0].update(recipient=binding("c")),
            lambda c: c["source"]["history"][0]["deliveries"][0]["recipient"].update(epoch=1),
            lambda c: c["source"]["items"][0].update(plan_version=1),
            lambda c: c["source"]["items"][0].update(assignee=binding("c")),
            lambda c: c["source"]["members"].append(binding("a")),
            lambda c: c["source"]["history"].append(deepcopy(c["source"]["history"][0])),
        ):
            case = scenario("mail", self.data)
            mutate(case)
            case["approval"]["scope_sha256"] = approved_scope(case)
            self.assertEqual(self.check_rejected(case)["status"], "refused")

    def test_index_private_history_missed_negative_acl_or_content_mismatch_rejected(self):
        for mutate in (
            lambda c: c["proofs"].pop("T22"),
            lambda c: c["staged"]["index"].pop(tag("counterexample")),
            lambda c: c["staged"]["index"][tag("skill")].update(read_only=False),
            lambda c: c["staged"].update(default_access="allow"),
            lambda c: c["staged"].update(mailbox_sha256=digest("copied mail")),
            lambda c: c["staged"].update(sessions=[tag("private")]),
            lambda c: c["staged"]["index"][tag("method")]["readers"].append(binding("c")),
            lambda c: c["staged"]["index"][tag("method")].update(content_sha256=digest("other")),
            lambda c: c["staged"]["index"][tag("method")].update(locator_sha256=digest("wrong source")),
            lambda c: c["staged"]["index"][tag("method")].update(version=5),
            lambda c: c.update(new="tencentdb"),
        ):
            case = scenario("index", self.data)
            mutate(case)
            self.check_rejected(case)

    def test_broken_or_unsafe_rollback_never_reenables_old_writer(self):
        for kind in ("mail", "index"):
            for mutate in (
                lambda c: c["rollback"].update(current_acl=False),
                lambda c: c["rollback"].pop("current_acl"),
                lambda c: c["rollback"]["freeze"].update(writers=["new"]),
                lambda c: c["rollback"]["readback"].update(revoked=[]),
                lambda c: c["live"].update(revocations_sha256=digest("old")),
                lambda c: c["live"]["events"].pop(),
                lambda c: c["live"]["events"][1].update(seq=50),
                lambda c: c["live"]["events"][0].update(op="unsupported"),
                lambda c: c["live"]["readback"].update(policy_rev=1),
                lambda c: c["live"].pop("oracle"),
            ):
                case = scenario(kind, self.data, True)
                mutate(case)
                case["live"]["events_sha256"] = digest(case["live"]["events"])
                result = self.check_rejected(case)
                self.assertEqual(result["writer_trace"], ["old", "off", "new", "off"])
        mail = scenario("mail", self.data, True)
        mail["rollback"]["readback"]["deliveries"].pop(tag("delivery3"))
        self.check_rejected(mail, "rollback_mismatch")
        index = scenario("index", self.data, True)
        index["rollback"]["readback"]["index"][tag("method")]["readers"].append(binding("b"))
        self.check_rejected(index, "rollback_mismatch")

    def test_incremental_acl_expansion_and_invalid_receipts_are_not_replayed(self):
        for kind, mutate in (
            ("index", lambda p: p["replacement"]["readers"].append(binding("c"))),
            ("index", lambda p: p["replacement"].update(version=1)),
            ("mail", lambda p: p.update(recipient=binding("c"))),
            ("mail", lambda p: p.update(state="done")),
        ):
            case = scenario(kind, self.data, True)
            live = case["live"]
            mutate(live["events"][0]["payload"])
            live["events_sha256"] = digest(live["events"])
            self.assertEqual(self.check_rejected(case)["status"], "read_only")


class OneScope(unittest.TestCase):
    def setUp(self):
        self.data = comparison()
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.journal = Path(tmp.name) / "journal"

    def test_requires_successful_applicable_migrations_and_single_scope(self):
        for mutate in (
            lambda b: b.update(scope=[b["scope"], b["scope"]]),
            lambda b: b["scope"].update(source_class="new_site"),
            lambda b: b["scope"].update(source_class="git"),
            lambda b: b["scope"].update(workspace=tag("foreign")),
            lambda b: b.update(mail=None),
            lambda b: b.update(index={"status": "switched"}),
            lambda b: b.update(mail=scenario("mail", self.data, True)),
            lambda b: b["scope"].update(group=tag("other group")),
            lambda b: b["checkpoint"].update(restored_acl_equal=False),
            lambda b: b["checkpoint"].update(cleanup_ms=900_001),
            lambda b: b.pop("exit_plan_sha256"),
            lambda b: b.pop("owner_approval_sha256"),
        ):
            step = batch(self.data)
            mutate(step)
            with self.assertRaises(Invalid):
                advance(self.journal, step, self.data)
        self.assertFalse(self.journal.exists())

    def test_rechecks_prior_batch_and_consumes_exactly_one_head(self):
        first = batch(self.data)
        result = advance(self.journal, first, self.data)
        self.assertEqual(result["batch"], 1)
        self.assertTrue(result["next_requires_checkpoint"])
        with self.assertRaises(Invalid):
            advance(self.journal, first, self.data)
        second = batch(self.data, result["head_sha256"])
        with self.assertRaisesRegex(Invalid, "reused_checkpoint"):
            advance(self.journal, {**second, "checkpoint": first["checkpoint"]}, self.data)
        with self.assertRaises(Invalid):
            advance(self.journal, {**second, "scope": first["scope"]}, self.data)
        self.assertEqual(advance(self.journal, second, self.data)["batch"], 2)
        self.assertEqual(read(self.journal / "00000002.json"), second)
