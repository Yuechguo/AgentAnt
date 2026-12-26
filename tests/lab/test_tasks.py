"""D13/D18 and E07 task boundary, with synthetic identities on disposable PG."""

from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
from threading import Barrier
from uuid import uuid4

from knowledge_fixture import REPORTS, Source
from test_service import CLAIM, GROUP, INBOX, RESOLVE, SEND, VERSION, LabCase, message
from tests.isolation.oracle import Run

A, B, C = "route-a", "cache-b", "review-c"
TASKS = GROUP + "/tasks"
T = TASKS + "/t-47"
FIXTURE = TASKS + "/t-42"
INTRO = {"scope": "Routing", "version": "v1", "baseline": "before", "metric": "hit rate",
         "limits": "steady requests only", "excludes": "no deployment"}
CRITERIA = {"metric": "hit rate", "baseline": "before", "verify": "compare --steady",
            "success": "same requests", "failure": "unequal denominator", "invalid": "missing trace"}
RESULT = {"original_version": "build-6", "finding": "Warm-up was included",
          "conditions": "Steady requests only"}
REF = {"source_id": REPORTS, "asset_id": "full", "version": "ev-12:r5"}


def fence(receipt):
    return {field: receipt[field] for field in ("item_version", "assignment_epoch")}


class Tasks(LabCase):
    def post(self, path, data, actor=A, *, sign=False, key=None, **kwargs):
        if sign:
            kwargs["owner"] = self.lab.owner({A: "a", B: "b", C: "c", "second-device": "a"}[actor])
        return self.request(path, actor, data, key or uuid4().hex, **kwargs)

    def create(self, people=(A, B), **kwargs):
        return self.post(TASKS, {"task_id": "t-47", "participants": list(people),
                                "observers": [] if C in people else [C]}, **kwargs)

    def handshake(self, people=(A, B)):
        for who in people:
            self.post(T + "/handshakes", {**INTRO, "scope": who}, who)
        for who in people:
            for peer in people:
                if who != peer:
                    self.post(T + "/handshake-acks", {"peer": peer, "difference": "resolved",
                                                       "constraints": "No warm-up"}, who)

    def turn(self, number, actor=A, topic="window", *, action=None, status=200, **more):
        if action:
            more["objection"] = {"objection_id": "denominator", "action": action, "reason": "check totals"}
        return self.post(T + "/rounds", {"topic_id": topic, "expected_round": number,
                                         "proposal": "Measure the steady interval", **more}, actor, status=status)

    def plan(self, topic="window", revision="v1", number=2, *, status=200, **more):
        data = {"topic_id": topic, "plan_rev": revision, "expected_round": number,
                "body": "同一窗口\n相同请求集合\n", "criteria": CRITERIA, "responsible": [A, B],
                "reviewers": [A, B], **more}
        receipt = self.post(T + "/plans", data, status=status)
        if status == 200:
            self.assertEqual(receipt["digest"], sha256(data["body"].encode()).hexdigest())
            return {"topic_id": topic, "plan_rev": revision, "digest": receipt["digest"], "decision": "AGREE"}

    def approved(self, topic="window", people=(A, B)):
        self.turn(0, A, topic)
        self.assertTrue(self.turn(1, B, topic)["converged"])
        signature = self.plan(topic, reviewers=list(people))
        for who in people:
            reply = self.post(T + "/agreements", signature, who, sign=True)
        self.assertEqual(reply["status"], "agreed")
        return signature

    def item(self, name, topic="window", *, status=200, **more):
        return self.post(T + "/items", {"item_id": name, "topic_id": topic, "plan_rev": "v1",
                                        "brief": "Compare windows", **more}, status=status)

    def test_discovery_handshake_and_personal_agreement(self):
        run = Run()
        self.assertEqual(self.request(FIXTURE)["plans"][0]["plan_rev"], "plan-4")
        self.assertEqual(self.create(key="first"), self.create(key="first"))
        self.post(TASKS, {"task_id": "bad", "participants": [A, B], "observers": [B]}, status=400)
        self.post(TASKS, {"task_id": "bad", "participants": [A, "missing"]}, status=404)
        first = self.request(TASKS + "?mine=true&limit=1", "second-device")
        self.assertEqual(first["next_cursor"], "t-42")
        rest = self.request(TASKS + "?mine=true&after=t-42", B)
        self.assertEqual([t["task_id"] for t in rest["tasks"]], ["t-47"])
        self.request(TASKS + "?mine=false", status=400)
        self.request(TASKS + "?after=unknown", status=410)
        self.assertEqual(set(self.request(T, C)), {"task_id", "role", "updated_at", "status"})
        for other in ("isolated", "other-workspace"):
            self.request(T, other, status=404)
        self.post(T + "/handshakes", INTRO, C, status=404)
        self.post(T + "/handshakes", INTRO, A)
        ack = {"peer": B, "difference": "resolved", "constraints": "Use same requests"}
        self.post(T + "/handshake-acks", ack, status=409)
        self.post(T + "/handshakes", INTRO, B)
        self.post(T + "/handshake-acks", {**ack, "difference": "pending"})
        self.post(T + "/handshake-acks", {**ack, "peer": A}, B)
        self.turn(0, status=409)
        self.post(T + "/handshake-acks", ack)
        self.turn(0)
        self.assertFalse(self.turn(1, "second-device")["converged"])
        self.plan(status=409)
        self.turn(2, B)
        signature = self.plan(number=3, legacy_md5="a" * 32)
        endpoint = T + "/agreements"
        self.post(endpoint, signature, status=403)
        self.post(endpoint, signature, owner=self.lab.owner("b"), status=403)
        self.post(endpoint, {**signature, "owner_id": "user-b"}, sign=True, status=400)
        self.post(endpoint, {**signature, "digest": "1" * 64}, sign=True, status=412)
        pending = self.post(endpoint, signature, sign=True, key="agree")
        self.assertEqual(pending["status"], "pending")
        self.post(endpoint, signature, sign=True, status=409)
        self.post(SEND, {**message(A, "AGREE " + run.sample("private_message")), "type": "ack",
                         "task_id": "t-47"}, B, status=201)
        self.item("run", status=412)
        _, second = self.lab.proxy()
        self.assertEqual(self.post(endpoint, signature, B, sign=True)["status"], "agreed")
        self.assertEqual(self.post(endpoint, signature, "second-device", sign=True,
                                   key="agree", port=second), pending)
        self.assertEqual(self.post(RESOLVE, {"operation": "action", "group_id": "pd-routing",
                                           "action": "agree_plan", "target": "tasks/t-47/agreements"},
                                   key="agree", port=second), {"status": "committed"})
        self.post(endpoint, signature, key="agree", status=403)
        self.post(endpoint, {**signature, "plan_rev": "old"}, key="agree", sign=True, status=409)
        self.item("run")
        detail = self.request(T)
        self.assertCountEqual(detail["plans"][0]["agreed_by"], ["user-a", "user-b"])
        self.assertIsNone(detail["items"][0]["assignee_id"])
        snap = self.post(GROUP + "/context/bootstrap", {"task_id": "t-47"}, "second-device")
        self.assertEqual(snap["task"]["plans"], detail["plans"])
        run.check(C, "bootstrap", [self.request(T, C), detail, snap])
        self.assertEqual(self.sql("""
            SELECT has_column_privilege('ant_proxy','task_agents','agreed_plan_rev','UPDATE'),
                   has_column_privilege('ant_proxy','task_agents','mail_grant_id','UPDATE'),
                   has_table_privilege('ant_proxy','agreements','UPDATE'),
                   has_table_privilege('ant_proxy','plan_revisions','DELETE')
        """), "f|f|f|f")
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE task_id='t-47' AND agent_id='route-a'")
        self.request(T, status=404)
        self.post(endpoint, signature, key="agree", sign=True, status=404)

    def test_two_agents_of_one_owner_cannot_supply_both_sides(self):
        alias = "notes-a"
        owner = self.lab.owner("a")
        self.post("/ant/v1/agents", {"agent_id": alias}, owner, status=201)
        self.post(GROUP + "/join", {"agent_id": alias}, owner, status=201)
        self.lab.session(alias, alias)
        self.create((A, alias), status=400)
        self.create((A, alias, B))
        for who in (A, alias, B):
            self.post(T + "/handshakes", INTRO, who)
        ack = {"difference": "resolved", "constraints": "No warm-up"}
        self.post(T + "/handshake-acks", {**ack, "peer": alias}, status=403)
        for who in (A, alias):
            self.post(T + "/handshake-acks", {**ack, "peer": B}, who)
            self.post(T + "/handshake-acks", {**ack, "peer": who}, B)
        self.turn(0)
        self.assertFalse(self.turn(1, alias)["converged"])
        self.turn(2, B)
        self.plan(number=3, responsible=[A], reviewers=[alias], status=400)
        self.post(T + "/consultations", {"consultation_id": "duplicate", "question": "window?",
                  "criteria": "same requests", "reviewers": [A, alias], "deadline_seconds": 90,
                  "evidence": []}, status=400)

    def test_three_owners_reopen_only_the_dependent_work_and_refuse_stale_votes(self):
        people = (A, B, C)
        self.create(people)
        self.handshake(people)
        self.turn(0, C, action="open")
        self.turn(1, A, action="resolve", status=409)
        self.turn(1, A)
        self.assertFalse(self.turn(2, B)["converged"])
        self.turn(3, C, action="resolve")
        self.turn(4, A)
        self.turn(5, B)
        old = self.plan(number=6, reviewers=[C])
        for who in people:
            self.post(T + "/agreements", old, who, sign=True)
        self.approved("latency", people)
        self.item("base", candidates=[A])
        self.item("in-flight")
        self.item("edge", "latency", depends_on=["base"])
        self.item("leaf", "latency", depends_on=["edge"])
        self.item("independent", "latency")
        intent = {"item_version": 1, "plan_rev": "v1"}
        self.post(T + "/items/base/claim", intent, B, status=403)
        self.post(T + "/items/leaf/claim", intent, status=409)
        claimed = self.post(T + "/items/in-flight/claim", intent, B)
        self.turn(6, C, action="reopen")
        snap = self.request(T)
        items = {r["item_id"]: r for r in snap["items"]}
        for item in ("base", "edge", "leaf", "in-flight"):
            self.assertEqual(items[item]["state"], "suspended")
        self.assertEqual(items["independent"]["state"], "available")
        self.assertEqual(items["in-flight"]["assignment_epoch"], 2)
        self.post(T + "/items/in-flight/release", fence(claimed), B, status=412)
        self.post(T + "/agreements", old, C, sign=True, status=412)
        self.turn(7, C, action="resolve")
        self.turn(8, A)
        self.turn(9, C)
        self.plan(number=10, previous_rev="v1", status=409)
        updated = self.plan(revision="v2", number=10, previous_rev="v1", reviewers=[C])
        for who in people:
            self.post(T + "/agreements", updated, who, sign=True)
        items = {r["item_id"]: r for r in self.request(T)["items"]}
        self.assertEqual(items["base"]["plan_rev"], "v2")
        self.assertEqual(items["edge"]["state"], "available")
        self.assertFalse(items["edge"]["dependencies_met"])
        self.assertEqual(items["in-flight"]["state"], "suspended")
        self.assertEqual(items["independent"]["item_version"], 1)
        self.post(T + "/items/base/claim", intent, status=412)
        self.post(T + "/items/independent/claim", intent)

    def test_deputy_requires_preapproval_and_a_separate_reviewer(self):
        people = (A, B, C)
        self.create(people)
        self.handshake(people)
        self.turn(0)
        self.turn(1, B)
        signature = self.plan(responsible=[B], reviewers=[A], deputies=[C])
        for who in (A, B):
            self.assertEqual(self.post(T + "/agreements", signature, who, sign=True)["status"], "pending")
        self.item("run", status=412)
        self.post(T + "/agreements", signature, C, sign=True)
        self.item("run")
        root = T + "/items/run/"
        claimed = self.post(root + "claim", {"item_version": 1, "plan_rev": "v1"}, B)
        pause = {**fence(claimed), "reason": "maintenance"}
        self.post(root + "suspend", pause, C, status=403)
        held = self.post(root + "suspend", pause, C, sign=True)
        request = self.post(root + "reassignment", {**fence(held), "reason": "resume later",
                            "checked_work": "never started", "external_ids": [], "evidence": [],
                            "outcome": "safe_to_resume"}, C, sign=True)
        action = {**fence(request), "handoff_id": request["handoff_id"], "reason": "checked"}
        for who in (B, C):
            self.post(root + "force-release", action, who, sign=True, status=403)
        self.assertEqual(self.post(root + "force-release", action, sign=True)["status"], "available")
        self.assertFalse(self.turn(2, restart=True)["converged"])
        self.assertEqual(self.request(T)["items"][0]["state"], "suspended")

    def test_cross_proxy_claim_release_and_rollback(self):
        self.create()
        self.handshake()
        self.approved()
        self.item("run")
        path = T + "/items/run/"
        _, other = self.lab.proxy()
        barrier = Barrier(2)

        def race(who, port):
            barrier.wait(timeout=5)
            conn = self.open_request(path + "claim", who, {"item_version": 1, "plan_rev": "v1"}, "race", port=port)
            try:
                with conn.getresponse() as reply:
                    return reply.status, who, json.loads(reply.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            left = pool.submit(race, A, self.port)
            right = pool.submit(race, B, other)
            (ok, former, claim), (conflict, successor, _) = sorted([left.result(), right.result()])
        self.assertEqual((ok, conflict), (200, 409))
        self.post(path + "release", fence(claim), successor, status=403)
        self.sql("""
            CREATE FUNCTION reject_release() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN RAISE EXCEPTION 'synthetic failure'; END $$;
            CREATE TRIGGER stop_release BEFORE INSERT ON audit_events
              FOR EACH ROW WHEN (NEW.operation='release_item') EXECUTE FUNCTION reject_release()
        """)
        self.post(path + "release", fence(claim), former, key="release", status=503)
        self.assertEqual(self.request(T)["items"][0]["state"], "claimed")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='release_item'"), "0")
        self.sql("DROP TRIGGER stop_release ON audit_events")
        receipt = self.post(path + "release", fence(claim), former, key="release")
        fresh = self.post(path + "claim", {"item_version": 3, "plan_rev": "v1"}, successor)
        self.assertEqual(fresh["assignment_epoch"], 3)
        self.assertEqual(receipt, self.post(path + "release", fence(claim), former, key="release", port=other))
        self.post(path + "release", fence(claim), former, status=412)
        self.assertEqual(self.request(T)["items"][0]["assignee_id"], successor)

    def test_departure_unknown_external_operation_must_not_reexecute(self):
        people = (A, B, C)
        self.create(people)
        self.handshake(people)
        self.approved(people=people)
        self.item("job")
        root = T + "/items/job/"
        self.post(root + "claim", {"item_version": 1, "plan_rev": "v1"}, B)
        self.request(GROUP + "/members/user-b", self.lab.owner("a"), method="DELETE", key="remove")
        self.request(T, B, status=401)
        item = self.request(T)["items"][0]
        self.assertEqual((item["state"], item["assignment_epoch"]), ("suspended", 2))
        self.assertEqual(item["eligible"], [A])
        accounting = {**fence(item), "reason": "lost contact", "outcome": "unknown", "external_ids": ["op-7"],
                      "checked_work": "No result yet", "evidence": []}
        self.post(root + "reassignment", accounting, C, sign=True, status=403)
        pending = self.post(root + "reassignment", accounting, sign=True)
        self.assertEqual(self.request(T)["handoffs"][0]["pause_reason"], "membership_revoked")
        proposal = {**fence(pending), "handoff_id": pending["handoff_id"], "reason": "Reviewed op-7"}
        self.post(root + "force-release", proposal, sign=True, status=403)
        self.post(root + "force-release", proposal, C, sign=True, status=409)
        self.post(root + "claim", {"item_version": pending["item_version"], "plan_rev": "v1"}, status=409)
        updated = self.post(root + "reassignment", {**accounting, **fence(pending), "outcome": "safe_to_resume",
                                                     "checked_work": "op-7 never started"}, sign=True)
        self.post(root + "force-release", proposal, C, sign=True, status=412)
        approved = {**proposal, **fence(updated), "handoff_id": updated["handoff_id"]}
        released = self.post(root + "force-release", approved, C, key="release", sign=True)
        self.assertEqual(released["status"], "available")
        self.assertIsNone(self.request(T)["items"][0]["assignee_id"])
        fresh = self.post(root + "claim", {"item_version": released["item_version"], "plan_rev": "v1"})
        self.assertEqual(fresh["assignment_epoch"], 3)
        self.assertEqual(self.post(root + "force-release", approved, C, sign=True, key="release"), released)
        self.assertEqual(self.request(T)["items"][0]["assignee_id"], A)

    def evidence(self):
        """Use the same version as the isolated Collector and knowledge tests."""
        _, port = self.lab.ingest()
        self.assertEqual(Source(self, REPORTS, port).publish(), REF["version"])

    def test_result_revisions_evidence_and_independent_review(self):
        self.evidence()
        self.create()
        self.handshake()
        self.turn(0, evidence=[REF], status=404)  # grant belongs to another task
        results = FIXTURE + "/results"
        run = Run()
        marker = run.sample("raw_report")
        mine = self.post(CLAIM, VERSION)
        data = {"item_id": "item-1", "plan_rev": "plan-4", "result": {**RESULT, "finding": marker},
                "evidence": [REF], **fence(mine)}
        self.post(FIXTURE + "/items/item-1/release", fence(mine))
        second = self.post(CLAIM, {**VERSION, "item_version": 3}, B)
        self.post(results, data, status=412)
        data.update(fence(second))
        self.post(results, data, status=403)
        self.post(results, {**data, "evidence": [{**REF, "version": "r4"}]}, B, status=404)
        submitted = self.post(results, data, B, key="submit")
        endpoint = results + "/" + submitted["result_id"] + "/reviews"
        self.assertEqual(self.post(results, data, B, key="submit"), submitted)
        check = {**fence(submitted), "accept": False, "reason": "Separate warm-up", "verification": "referenced"}
        self.post(endpoint, check, B, sign=True, status=403)
        self.post(endpoint, check, status=403)
        self.post(endpoint, {**check, "accept": True, "skip_reason": "test"}, sign=True, status=400)
        retry = self.post(endpoint, check, sign=True)
        self.assertEqual(retry["status"], "claimed")
        data.update(fence(retry))
        new = self.post(results, data, B, key="again")
        self.post(endpoint, {**check, **fence(new)}, sign=True, status=412)
        approved = {**fence(new), "accept": True, "reason": "Read raw evidence", "skip_reason": "one-off",
                    "verification": "inspected"}
        path = results + "/" + new["result_id"] + "/reviews"
        receipt = self.post(path, approved, sign=True, key="final")
        self.assertEqual((receipt["status"], receipt["review_mode"]), ("accepted", "ordinary"))
        self.assertEqual(len(self.request(FIXTURE)["results"]), 2)
        run.check(C, "summary", self.request(FIXTURE, C))
        self.post(CLAIM, {**VERSION, "item_version": receipt["item_version"]}, status=409)
        self.post(FIXTURE + "/items", {"item_id": "item-2", "topic_id": "window", "plan_rev": "plan-4",
                                      "brief": "Recheck denominators", "depends_on": ["item-1"]})
        self.assertTrue(self.request(FIXTURE)["items"][1]["dependencies_met"])
        self.sql("UPDATE task_packets SET pins=jsonb_set(pins,'{0,run_id}',to_jsonb(gen_random_uuid())) "
                 "WHERE agent_id='route-a' AND task_id='t-42'")
        view = self.request(FIXTURE)
        self.assertFalse(view["items"][1]["dependencies_met"])
        run.check(A, "summary", view)
        self.assertFalse(view["results"])
        self.post(FIXTURE + "/items/item-2/claim", VERSION, status=409)
        self.assertTrue(self.request(FIXTURE, B)["items"][1]["dependencies_met"])
        self.post(path, approved, sign=True, key="final", status=404)
        self.sql("DELETE FROM source_readers WHERE agent_id='cache-b'")
        self.assertFalse(self.request(FIXTURE, B)["results"])
        self.post(results, data, B, key="again", status=404)

    def test_completed_work_goes_to_review_not_to_the_next_claimant(self):
        self.evidence()
        root = FIXTURE + "/items/item-1/"
        mine = self.post(CLAIM, VERSION)
        stopped = self.post(root + "suspend", {**fence(mine), "reason": "offline"}, sign=True)
        accounting = {**fence(stopped), "reason": "check service", "external_ids": ["run-3"],
                      "checked_work": "already finished", "outcome": "completed", "evidence": [REF],
                      "observed_result": RESULT}
        request = self.post(root + "reassignment", accounting, sign=True)
        approval = {**fence(request), "handoff_id": request["handoff_id"], "reason": "inspected run-3"}
        queued = self.post(root + "force-release", approval, B, sign=True)
        self.assertEqual(queued["status"], "submitted")
        self.post(CLAIM, {**VERSION, "item_version": queued["item_version"]}, B, status=409)
        path = FIXTURE + "/results/" + queued["result_id"] + "/reviews"
        check = {**fence(queued), "accept": True, "verification": "inspected",
                 "reason": "independent check", "skip_reason": "lab only"}
        self.assertEqual(self.post(path, check, B, sign=True)["status"], "accepted")
        self.assertEqual(self.request(FIXTURE)["handoffs"][0]["pause_reason"], "offline")

    def test_sealed_room_cannot_leak_history_votes_counts_or_a_blind_label(self):
        self.create((A, B, C))
        rooms = T + "/consultations"
        room = rooms + "/eye"
        run = Run()
        history = run.sample("private_message")
        sealed = run.sample("model_fragment")
        self.post(SEND, {**message(B, history), "task_id": "t-47"}, status=201)
        question = {"consultation_id": "eye", "question": "What window?", "criteria": "Same requests",
                    "reviewers": [A, B], "deadline_seconds": 600, "evidence": []}
        self.post(rooms, {**question, "blind": True}, status=400)
        self.post(rooms, question)
        self.request(room, C, status=404)
        self.assertFalse(self.request(T, C)["consultations"])
        initial = self.request(room, B)
        self.assertEqual(initial["review_mode"], "ordinary")
        run.check(B, "summary", initial)
        opinion = {"action": "advise", "suggestion": sealed, "evidence": [], "confidence": 90,
                   "validation_cost": "one trial", "failure_conditions": "different requests",
                   "retry_when": "traces ready"}
        receipt = self.post(room + "/opinions", opinion, key="sealed")
        for who in (A, B):
            waiting = self.request(room, who)
            run.check(who, "summary", waiting)
            self.assertEqual(waiting, initial)
        self.assertEqual(self.post(room + "/opinions", opinion, key="sealed"), receipt)
        self.post(room + "/opinions", opinion, status=409)
        critique = {"target": A, "critique": "Align the clocks"}
        self.post(room + "/critiques", critique, B, status=409)
        self.post(room + "/decision", {"decision": "go"}, sign=True, status=409)
        self.assertEqual(self.sql("""
            SET ROLE ant_proxy;
            SELECT has_table_privilege('task_opinions','SELECT'),count(*) FROM revealed_task_opinions;
        """), "f|0")
        snap = self.post(GROUP + "/context/bootstrap", {"task_id": "t-47"}, B)
        search = self.post(GROUP + "/knowledge/search", {"query": run.marker("model_fragment")}, B)
        self.assertEqual(search["hits"], [])
        run.check(B, "summary", [snap, receipt, self.request(T, B), self.request(INBOX), search])
        for table in ("action_receipts", "audit_events", "event_outbox", "task_packets"):
            run.check(C, "audit", self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        self.post(room + "/opinions", {**opinion, "suggestion": "Steady"}, B)
        revealed = self.request(room, B)
        self.assertEqual(revealed["phase"], "revealed")
        self.assertTrue(run.marker("model_fragment") in json.dumps(revealed))
        self.request(room, C, status=404)
        self.post(room + "/critiques", critique, B)
        self.post(room + "/decision", {"decision": "stop"}, B, sign=True, status=403)
        self.post(room + "/decision", {"decision": "one trial"}, sign=True)
        self.assertEqual(self.request(room)["phase"], "decided")
        run.check(C, "log", (self.lab.root / "service.log").read_bytes())
        self.post(rooms, {**question, "consultation_id": "timed"})
        self.post(rooms + "/timed/opinions", {"action": "decline"}, B)
        self.sql("UPDATE task_consultations SET deadline=now()-interval '1 second' WHERE consultation_id='timed'")
        self.assertEqual(self.request(rooms + "/timed")["opinions"], [{"action": "decline", "agent_id": B}])
        self.post(rooms + "/timed/opinions", opinion, status=409)
        self.sql("UPDATE task_agents SET mail_grant_id=NULL WHERE task_id='t-47' AND agent_id='cache-b'")
        self.request(room, B, status=404)
