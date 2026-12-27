"""Native workflow gates on real PG16. No external identities, runtimes or models."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
import time

from knowledge_fixture import METHODS, SEARCH, Source, ref
from test_service import GROUP, INBOX, SEND, LabCase, message

A, B, C = "route-a", "cache-b", "review-c"
REGISTRY, RUNS = GROUP + "/registry", GROUP + "/workflows"
RUNTIME, TRIGGERS = GROUP + "/runtime", GROUP + "/workflow-triggers"


def service(capability="sre.check", **kwargs):
    return {"capability": capability, "description": "Check a synthetic metric",
            "version": "v1", "kind": "expertise", "mode": "autonomous",
            "callers": [A], "readers": [A], "input_schema": {"field": "string"},
            "output_schema": {"answer": "string"}, **kwargs}


def spec(n=1, **kwargs):
    steps = [{"step_id": f"W{i+1:02}", "capability": "sre.check", "version": "v1",
              "input": {"field": f"metric-{i}"}} for i in range(n)]
    return {"name": "check", "steps": steps, "timeout_seconds": 120, **kwargs}


def result(epoch, answer="confirmed", **kwargs):
    return {"action": "result", "lease_epoch": epoch, "output": {"answer": answer}, **kwargs}


class NativeWorkflows(LabCase):
    def setUp(self):
        super().setUp()
        self.oa, self.ob = self.lab.owner("a"), self.lab.owner("b")

    def publish(self, **kwargs):
        r = self.request(REGISTRY, B, service(**kwargs), "publish", owner=self.ob)
        self.service = r["service_id"]
        self.queue = f"{RUNTIME}/{self.service}/requests"
        self.request(f"{RUNTIME}/{self.service}/heartbeat", B,
                     {"accepting": True, "load": 0}, "alive")

    def start(self, body=None, key="start"):
        doc = self.request(RUNS, A, body or spec(), key)
        self.run_path = RUNS + "/" + doc["run_id"]
        self.pending = self.request(self.queue, B)["requests"]
        self.step = self.queue + "/" + self.pending[0]["request_id"]
        return doc

    def test_fanout_is_atomic_and_only_typed_requests_can_run(self):
        self.publish(hourly_limit=2)
        self.request(SEND, A, message(body=json.dumps({"protocol": "agentant.workflow/1",
                                                       "type": "request"})), "fake", status=201)
        self.assertFalse(self.request(self.queue, B)["requests"])
        bad = spec(2)
        bad["steps"][1]["input"]["command"] = "ignored"
        self.request(RUNS, A, bad, "start", status=400)
        self.request(RUNS, A, spec(3), "over", status=429)
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_runs"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM messages"), "1")
        self.assertEqual(self.sql("SELECT coalesce(sum(used),0) FROM registry_quota"), "0")
        self.request(RUNS, C, spec(), "denied", status=404)
        receipt = self.start(spec(2))
        self.assertEqual(self.request(RUNS, A, spec(2), "start"), receipt)
        self.request(RUNS, A, spec(1), "start", status=409)
        self.assertEqual(len(self.pending), 2)
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "3")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_steps"), "2")
        for other in (B, C, "other-workspace"):
            self.assertEqual(self.request(RUNS, other)["runs"], [])
            self.request(self.run_path, other, status=404)
            self.request(self.run_path + "/events", other, status=404)
        self.assertEqual(self.request(self.run_path, "second-device")["requester"], A)
        self.assertEqual(self.request(self.run_path)["completed"], 0)

    def test_lease_race_progress_takeover_and_late_result(self):
        self.publish()
        self.start()
        self.lab.session("other-b", B)
        _, second = self.lab.proxy()

        def compete(pair):
            who, port = pair
            with closing(self.open_request(self.step, who, {"action": "accept"}, who, port=port)) as conn:
                with conn.getresponse() as reply:
                    return reply.status, who, json.loads(reply.read())

        with ThreadPoolExecutor(2) as pool:
            claims = sorted(pool.map(compete, [(B, self.port), ("other-b", second)]))
        self.assertEqual([r[0] for r in claims], [200, 409])
        _, winner, lease = claims[0]
        loser = claims[1][1]
        self.assertEqual(lease["lease_epoch"], 1)
        self.assertEqual(self.request(self.step, winner, {"action": "accept"}, winner), lease)
        self.request(self.step, loser, result(1), "wrong-device", status=409)
        self.request(self.step, winner, {"action": "progress", "lease_epoch": 1, "percent": 55}, "p")
        self.request(self.step, winner, {"action": "progress", "lease_epoch": 1, "percent": 20}, "back", status=400)
        self.request(self.step, winner, {"action": "uncertain", "lease_epoch": 1}, "stop")
        self.assertEqual(self.request(self.queue, B)["requests"][0]["status"], "uncertain")
        self.request(self.step, loser, {"action": "accept"}, "retry", status=409)
        self.request(self.step, loser, {"action": "takeover"}, "take", status=403)
        next_lease = self.request(self.step, loser, {"action": "takeover"}, "take", owner=self.ob)
        self.assertEqual(next_lease["lease_epoch"], 2)
        self.request(self.step, winner, result(1), "late", status=409)
        self.request(self.step, loser, result(2, 23), "wrong-type", status=400)
        usage = {"tokens": 121, "duration_ms": 305, "cost_micros": 900}
        sent = self.request(self.step, loser, result(2, usage=usage), "finish")
        self.assertEqual(self.request(self.step, loser, result(2, usage=usage), "finish"), sent)
        run = self.request(self.run_path)
        self.assertEqual(run["status"], "ready")
        self.assertEqual(run["steps"][0]["usage"], usage)
        events = self.request(self.run_path + "/events?after=2")
        self.assertEqual(events["next"], run["revision"])
        self.assertEqual([e["revision"] for e in events["events"]], list(range(3, events["next"]+1)))
        self.assertNotIn("confirmed", json.dumps(events))
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")

    def test_decline_quorum_and_server_control_fence_new_execution(self):
        self.publish()
        self.start(spec(3, required=1))
        control = self.run_path + "/control"

        def command(action, status=200):
            version = self.request(self.run_path)["revision"]
            return self.request(control, A, {"action": action, "revision": version}, action, status=status)

        command("pause")
        self.assertFalse(self.request(self.queue, B)["requests"])
        self.request(self.step, B, {"action": "accept"}, "blocked", status=409)
        command("resume")
        self.request(self.step, B, {"action": "accept"}, "claim")
        self.request(self.step, B, {"action": "decline", "lease_epoch": 1, "reason": "no data"}, "no")
        self.assertEqual(self.request(self.run_path)["status"], "running")
        url = self.queue + "/" + self.pending[1]["request_id"]
        self.request(url, B, {"action": "accept"}, "claim")
        self.request(url, B, result(1), "yes")
        run = self.request(self.run_path)
        self.assertCountEqual([s["status"] for s in run["steps"]], ["result", "declined", "cancelled"])
        self.assertEqual(run["status"], "ready")
        command("cancel")
        self.assertEqual(self.request(self.run_path)["status"], "cancelled")
        self.assertFalse(self.request(self.queue, B)["requests"])

    def test_correction_invalidates_review_and_publish_is_exactly_once(self):
        self.publish(mode="interactive")
        self.start()
        self.request(self.step, B, {"action": "accept"}, "interactive", status=403)
        self.request(self.step, B, {"action": "accept"}, "interactive", owner=self.ob)
        old = self.request(self.step, B, result(1), "ans")
        stage, approve = self.run_path + "/draft", self.run_path + "/approve"

        def draft(body):
            payload = {"body": body, "revision": self.request(self.run_path)["revision"], "recipients": [C]}
            r = self.request(stage, A, payload, body)
            self.assertEqual(self.request(self.run_path)["draft"]["body"], body)
            return {"digest": r["digest"], "revision": r["revision"]}

        previous = draft("old")
        amendment = {"action": "correction", "previous_id": old["result_id"], "output": {"answer": "updated"}}
        self.request(self.step, B, amendment, "fix", status=403)
        self.request(self.step, B, amendment, "fix", owner=self.ob)
        self.assertIsNone(self.request(self.run_path)["draft"])
        self.request(approve, A, previous, "publish", owner=self.oa, status=412)
        current = draft("new")
        self.request(approve, A, current, "publish", owner=self.ob, status=403)
        self.request(approve, A, current, "publish", status=403)
        self.request(approve, A, {**current, "digest": "f"*64}, "publish", owner=self.oa, status=412)
        self.assertFalse(self.request(INBOX, C)["deliveries"])
        published = self.request(approve, A, current, "publish", owner=self.oa)
        self.assertEqual(self.request(approve, A, current, "publish", owner=self.oa), published)
        self.request(approve, A, current, "other", owner=self.oa, status=412)
        only, = self.request(INBOX, C)["deliveries"]
        self.assertEqual(only["body"], "new")
        self.assertEqual(published["message_ids"], [only["message_id"]])
        self.assertEqual(self.request(self.run_path)["status"], "published")
        self.request(self.step, B, amendment, "later", owner=self.ob, status=409)

    def test_delegation_is_not_an_agent_login_and_revocation_fences_inflight_work(self):
        self.publish(mode="delegated")
        self.start(spec(2))
        grant = {"service_id": self.service, "max_calls": 1, "ttl_seconds": 90}
        url = RUNTIME + "/grants"
        self.request(url, B, grant, "issue", status=403)
        issued = self.request(url, B, grant, "issue", owner=self.ob)
        self.lab.tokens["runner"] = issued.pop("token")
        self.assertEqual(self.request(url, B, grant, "issue", owner=self.ob), issued)
        self.assertNotIn(self.lab.tokens["runner"], self.sql("SELECT result::text FROM action_receipts"))
        for path in (INBOX, RUNS, REGISTRY, "/ant/v1/me/session"):
            self.request(path, "runner", status=401)
        self.request(self.step, "runner", status=403)
        self.sql("INSERT INTO request_agent_limits VALUES ('lab','pd-routing','cache-b',1,'mail',1000,60,0)")
        self.request(self.queue, "runner", status=429)
        self.request(self.queue, B, status=429)
        self.sql("DELETE FROM request_agent_limits WHERE agent_id='cache-b'")
        self.request(self.step, B, {"action": "accept"}, "agent", status=403)
        self.request(self.step, "runner", {"action": "accept"}, "runner")
        self.assertIn("field", self.request(self.step, "runner")["input"])
        other = self.queue + "/" + self.pending[1]["request_id"]
        self.request(other, "runner", {"action": "accept"}, "runner", status=429)
        self.assertEqual(self.request(url, B, owner=self.ob)["grants"][0]["used_calls"], 1)
        self.request(url + "/" + issued["grant_id"], B, key="stop", owner=self.ob, method="DELETE")
        self.request(self.step, "runner", result(1), "late", status=401)
        self.request(self.queue, "runner", status=401)
        self.assertEqual(self.request(self.run_path)["completed"], 0)

    def test_replay_safe_recovery_and_partial_deadline(self):
        self.publish(replay_safe=True)
        self.start(spec(2, allow_partial=True))
        self.request(self.step, B, {"action": "accept"}, "get")
        self.sql("UPDATE workflow_steps SET lease_until=now() WHERE status='accepted'")
        self.wait_sql("SELECT count(*) FROM workflow_steps WHERE status='pending'", "2")
        retry = self.request(self.step, B, {"action": "accept"}, "retry")
        self.assertEqual(retry["lease_epoch"], 2)
        self.request(self.step, B, result(1), "stale", status=409)
        self.request(self.step, B, result(2), "done")
        self.sql("UPDATE workflow_runs SET deadline=now()")
        self.wait_sql("SELECT status FROM workflow_runs", "ready")
        self.assertCountEqual([s["status"] for s in self.request(self.run_path)["steps"]], ["timeout", "result"])
        self.request(self.queue + "/" + self.pending[1]["request_id"], B, {"action": "accept"}, "late", status=409)

    def test_last_attempt_expiring_while_paused_converges_on_resume(self):
        self.publish(replay_safe=True)
        self.start()
        for attempt in range(1, 4):
            lease = self.request(self.step, B, {"action": "accept"}, f"attempt-{attempt}")
            self.assertEqual(lease["lease_epoch"], attempt)
            if attempt < 3:
                self.sql("UPDATE workflow_steps SET lease_until=now()")
                self.wait_sql("SELECT status FROM workflow_steps", "pending")
        control = self.run_path + "/control"
        paused = self.request(control, A, {"action": "pause", "revision": self.request(self.run_path)["revision"]},
                              "pause")
        # Observe a real clock pass using a second run, not a fixed sleep.
        self.request(RUNS, A, spec(name="sentinel"), "second")
        self.sql("""BEGIN; UPDATE workflow_steps SET lease_until=now() WHERE status='accepted';
                    UPDATE workflow_runs SET deadline=now() WHERE name='sentinel'; COMMIT;""")
        self.wait_sql("SELECT status FROM workflow_runs WHERE name='sentinel'", "failed")
        self.assertEqual(self.request(self.run_path)["revision"], paused["revision"])
        self.request(control, A, {"action": "resume", "revision": paused["revision"]}, "resume")
        self.wait_sql("SELECT status FROM workflow_runs WHERE name='check'", "failed")
        self.assertEqual(self.request(self.run_path)["steps"][0]["status"], "failed")
        self.request(self.step, B, result(3), "late", status=409)

    def test_ambiguous_expiry_never_retries_or_silently_turns_into_a_partial(self):
        self.publish()
        self.start(spec(allow_partial=True))
        self.request(self.step, B, {"action": "accept"}, "get")
        self.sql("UPDATE workflow_steps SET lease_until=now()")
        self.wait_sql("SELECT status FROM workflow_steps", "uncertain")
        self.request(self.step, B, {"action": "accept"}, "retry", status=409)
        self.sql("UPDATE workflow_runs SET deadline=now()")
        self.wait_sql("SELECT status FROM workflow_runs", "failed")

    def test_event_dedupe_and_timer_survive_proxy_change(self):
        self.publish()
        _, port = self.lab.proxy()
        template = {"workflow": spec(), "on": {"kind": "event", "name": "release"}, "count": 1, "ttl_seconds": 600}
        self.request(TRIGGERS, A, template, "create", status=403)
        trigger = self.request(TRIGGERS, A, template, "create", owner=self.oa)["trigger_id"]
        event = {"event": "release", "event_id": "release-23"}
        path = f"{TRIGGERS}/{trigger}/events"
        self.request(path, C, event, "ev", status=404)
        first = self.request(path, A, event, "ev")
        self.assertEqual(first, self.request(path, A, event, "ev2", port=port))
        self.request(path, A, {**event, "event_id": "release-24"}, "ev3", status=409)
        timer = {**template, "on": {"kind": "timer", "at": int(time.time())}}
        self.request(TRIGGERS, A, timer, "timer", owner=self.oa)
        self.wait_sql("SELECT count(*) FROM workflow_runs", "2")
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_triggers WHERE status='completed'"), "2")

    def test_memdb_withdrawal_hides_result_and_blocks_publication(self):
        _, ingest = self.lab.ingest()
        source = Source(self, METHODS, ingest)
        source.publish()
        pin = ref(self.request(SEARCH, B, {"query": "request sets"}, "find")["hits"][0])
        self.publish()
        self.start()
        self.request(self.step, B, {"action": "accept"}, "get")
        self.request(self.step, B, result(1, asset_refs=[pin]), "reply")
        run = self.request(self.run_path)
        self.assertEqual(run["steps"][0]["asset_refs"], [pin])
        draft = {"body": "reviewed", "recipients": [C], "revision": run["revision"]}
        self.request(self.run_path + "/draft", A, draft, "draft", status=404)
        staged = self.request(self.run_path + "/draft", A, {**draft, "recipients": [B]}, "draft")
        source.write(source.url, None, method="DELETE")
        self.request(self.run_path, A, status=404)
        self.request(self.run_path + "/approve", A, {k: staged[k] for k in ("revision", "digest")},
                     "publish", owner=self.oa, status=404)
