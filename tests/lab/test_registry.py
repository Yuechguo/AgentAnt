"""Registry ACLs, live pins and workflow admission on disposable PG16 and real proxies."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import threading
from uuid import uuid4

from knowledge_fixture import METHODS, REPORTS, SEARCH, Source, asset, ref
from sandbox import ROOT
from test_service import GROUP, RESOLVE, LabCase
from tests.isolation.oracle import Run

A, B, C = "route-a", "cache-b", "review-c"
REGISTRY = GROUP + "/registry"
ACCESS = REGISTRY + "/access"
WORKFLOWS = GROUP + "/workflows"
OFFER = {"role": "cpm", "capability": "fde.cpm", "version": "v1", "kind": "expertise",
         "description": "Synthetic weekly update", "input_schema": {"field": "string"},
         "output_schema": {"answer": "string"}}


def workflow(**fields):
    step = {"step_id": "one", "capability": OFFER["capability"], "version": "v1",
            "input": {"field": "state"}, **fields}
    return {"name": "registry-check", "timeout_seconds": 120, "steps": [step]}


class Registry(LabCase):
    def setUp(self):
        super().setUp()
        self.owners = {actor: self.lab.owner(label) for actor, label in zip((A, B, C), "abc")}

    def publish(self, actor=B, key=None, **fields):
        doc = {**OFFER, **fields}
        receipt = self.request(REGISTRY, actor, doc, key or uuid4().hex, owner=self.owners[actor])
        return receipt["service_id"]

    def beat(self, sid, actor=B, load=0, accepting=True, key=None, status=200):
        return self.request(f"{REGISTRY}/{sid}/heartbeat", actor, {"accepting": accepting, "load": load},
                            key or uuid4().hex, status=status)

    def decide(self, request, action, key=None, status=200):
        return self.request(ACCESS + "/" + request, B, {"action": action}, key or uuid4().hex,
                            owner=self.owners[B], status=status)

    def test_populated_native_tables_refuse_downgrade(self):
        def down(name):
            return (ROOT / "db/migrations" / f"{name}.down.sql").read_text(encoding="utf-8")

        def blocked(name, expected, prepare=""):
            # Only the intended guard counts as success, not a missing grant,
            # SQL error, or the incidental presence of a dependent view.
            self.sql(f"""BEGIN;
                {prepare}
                DO $check$ BEGIN
                    EXECUTE $down${down(name)}$down$;
                    RAISE EXCEPTION 'unexpected downgrade';
                EXCEPTION WHEN raise_exception THEN
                    IF SQLERRM <> '{expected}' THEN RAISE; END IF;
                END $check$;
                ROLLBACK;""")

        self.publish(callers=[A])
        blocked("0018_registry", "Reconcile and archive registered services before downgrade",
                down("0020_federation") + down("0019_workflows"))
        self.request(WORKFLOWS, A, workflow(provider=B), "start")
        blocked("0019_workflows", "Reconcile and archive native workflows before downgrade",
                down("0020_federation"))
        blocked("0020_federation", "Cannot discard federated mappings or login provenance",
                """INSERT INTO federated_subjects(issuer,subject_hash,workspace_id,owner_id)
                   VALUES ('https://idp.example.invalid',sha256('fixture'::bytea),'lab','user-a');""")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_runs"), "1")

    def test_owner_only_registration_private_descriptor_and_immutable_revisions(self):
        probe = Run()
        doc = {**OFFER, "description": probe.sample("private_message")}
        for proof in (None, self.owners[A]):
            self.request(REGISTRY, B, doc, "publish", owner=proof, status=403)
        sid = self.publish(key="publish", **doc)
        path = REGISTRY + "/" + sid
        self.assertEqual(sid, self.publish(key="publish", **doc, callers=[], readers=[],
                                           mode="interactive", hourly_limit=60, replay_safe=False))
        self.request(REGISTRY, B, OFFER, "publish", owner=self.owners[B], status=409)
        self.request(REGISTRY, B, doc, "duplicate", owner=self.owners[B], status=409)
        resolved = {"group_id": "pd-routing", "operation": "action",
                    "action": "publish_registry", "target": "registry"}
        self.assertEqual(self.request(RESOLVE, B, resolved, "publish"), {"status": "committed"})
        entry, = self.request(REGISTRY + "?role=cpm&kind=expertise&capability=fde.cpm")["services"]
        self.assertEqual(entry, {"agent_id": B, "service_id": sid, "role": "cpm", "capability": "fde.cpm",
                                 "kind": "expertise", "version": "v1", "mode": "interactive",
                                 "online": False, "accepting": False, "load": 0,
                                 "can_read": False, "can_invoke": False})
        for query in ("?role=lead", "?kind=compute", "?capability=fde"):
            self.assertFalse(self.request(REGISTRY + query)["services"])
        self.assertFalse(self.request(REGISTRY, "other-workspace")["services"])
        for actor in (A, C, "other-workspace", "isolated"):
            probe.check(actor, "directory", self.request(path, actor, status=404))
        details = self.request(path, B)
        probe.check(B, "body", details, require="private_message")
        self.assertTrue(details["can_read"])
        self.assertFalse(details["can_invoke"] or details["replay_safe"])
        self.assertEqual((details["hourly_limit"], details["asset"]), (60, None))
        self.beat(sid, A, status=404)
        self.request(path, B, key="stop", method="DELETE", status=403)
        self.request(path, A, key="stop", method="DELETE", owner=self.owners[A], status=404)
        stop = dict(key="stop", method="DELETE", owner=self.owners[B])
        self.assertEqual(self.request(path, B, **stop), self.request(path, B, **stop))
        self.request(REGISTRY, B, doc, "publish", owner=self.owners[B], status=404)
        self.assertNotEqual(sid, self.publish())
        self.request(path, B, status=404)
        self.beat(sid, status=404)
        for table in ("action_receipts", "audit_events", "event_outbox"):
            probe.check(B, "audit", self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        self.assertEqual(self.sql("""
            SELECT has_column_privilege('ant_proxy','registry_services','input_schema','UPDATE'),
                   has_table_privilege('ant_worker','live_registry','SELECT'),
                   has_table_privilege('ant_worker','registry_access','SELECT'),
                   has_table_privilege('ant_worker','registry_quota','SELECT')
        """), "f|f|f|f")

    def test_closed_schema_and_complete_allowlists_before_commit(self):
        for change in ({"agent_id": A}, {"execute": True}, {"role": "../admin"}, {"version": ".."},
                       {"kind": "shell"}, {"mode": "open"}, {"description": " \n"},
                       {"description": "é" * 1025}, {"input_schema": {}}, {"output_schema": []},
                       {"input_schema": {"field": {"type": "string"}}},
                       {"input_schema": {"field": "object"}}, {"output_schema": {"..": "boolean"}},
                       {"input_schema": {f"f{i}": "string" for i in range(17)}},
                       {"hourly_limit": 0}, {"readers": [A, A]}, {"callers": [B]},
                       {"discoverers": [], "callers": [A]}, {"asset": {"source_id": METHODS}}):
            self.request(REGISTRY, B, {**OFFER, **change}, "bad", owner=self.owners[B], status=400)
        self.request(REGISTRY, B, {**OFFER, "readers": [A, "not-bound"]}, "bad",
                     owner=self.owners[B], status=404)
        self.assertEqual(self.sql("""SELECT (SELECT count(*) FROM registry_services),
                                           (SELECT count(*) FROM registry_access),
                                           (SELECT count(*) FROM action_receipts)"""), "0|0|0")
        for query in ("?kind=unknown", "?role=..", "?after=no", "?agent_id=cache-b"):
            self.request(REGISTRY + query, status=400)
        fields = {"state": "string", "n": "integer", "ratio": "number", "ok": "boolean"}
        sid = self.publish(input_schema=fields, discoverers=[A], readers=[A])
        path = REGISTRY + "/" + sid
        self.assertEqual(self.request(path)["input_schema"], fields)
        self.assertFalse(self.request(REGISTRY, C)["services"])
        self.request(path, C, status=404)
        self.request(path + "/access", C, {"permission": "read"}, "guess", status=404)
        self.request(WORKFLOWS, A, workflow(provider=B), "read-only", status=404)
        records = self.request(ACCESS + "?status=approved", B)["requests"]
        ids = {item["permission"]: item["request_id"] for item in records}
        self.assertEqual(set(ids), {"read", "discover"})
        self.decide(ids["read"], "revoke")
        self.request(path, A, status=404)
        self.assertFalse(self.request(REGISTRY)["services"][0]["can_read"])
        self.decide(ids["discover"], "revoke")
        self.assertFalse(self.request(REGISTRY)["services"])

    def test_approval_is_one_permission_and_revoke_fences_live_work(self):
        sid = self.publish(mode="autonomous")
        self.beat(sid)
        path = REGISTRY + "/" + sid
        ask = path + "/access"
        body = {"permission": "invoke"}
        self.request(ask, A, {**body, "requester_id": C}, "ask", status=400)
        self.request(ask, A, {"permission": "discover"}, "ask", status=400)
        receipt = self.request(ask, A, body, "ask")
        self.assertEqual(receipt, self.request(ask, "second-device", body, "ask"))
        self.request(ask, A, body, "duplicate", status=409)
        rid = receipt["request_id"]
        decision = ACCESS + "/" + rid
        self.assertEqual(self.request(ACCESS, B)["requests"], [
            {"request_id": rid, "service_id": sid, "requester_id": A,
             "requester_epoch": 1, "permission": "invoke", "status": "pending"}])
        for actor in (A, C, "other-workspace"):
            self.assertFalse(self.request(ACCESS, actor)["requests"])
        self.request(WORKFLOWS, A, workflow(), "not-yet", status=404)
        for proof in (None, self.owners[A]):
            self.request(decision, B, {"action": "approve"}, "approve", owner=proof, status=403)
        self.request(decision, A, {"action": "approve"}, "approve", owner=self.owners[A], status=404)
        self.request(decision, B, {"action": "approve", "permission": "read"}, "approve",
                     owner=self.owners[B], status=400)
        approved = self.decide(rid, "approve", "approve")
        self.assertEqual(approved, self.decide(rid, "approve", "approve"))
        self.assertFalse(self.request(ACCESS, B)["requests"])
        self.request(path, status=404)
        self.assertTrue(self.request(REGISTRY)["services"][0]["can_invoke"])
        self.request(WORKFLOWS, A, workflow(), "start")
        queue = f"{GROUP}/runtime/{sid}/requests"
        request, = self.request(queue, B)["requests"]
        step = queue + "/" + request["request_id"]
        read = {"permission": "read"}
        denied = self.request(ask, A, read, "read")["request_id"]
        self.decide(denied, "deny")
        self.decide(denied, "approve", status=409)
        self.decide(self.request(ask, A, read, "again")["request_id"], "approve")
        self.assertTrue(self.request(path)["can_invoke"])
        self.request(decision, B, {"action": "revoke"}, "revoke", status=403)
        self.decide(rid, "revoke")
        self.assertFalse(self.request(path)["can_invoke"])
        self.assertFalse(self.request(queue, B)["requests"])
        self.request(step, B, {"action": "accept"}, "late", status=404)
        self.request(ask, A, body, "ask", status=404)
        self.request(ask, A, body, "resurrect", status=409)
        self.decide(rid, "approve", "approve", status=404)
        self.request(WORKFLOWS, A, workflow(), "again", status=404)
        self.assertEqual(self.sql("SELECT sum(used) FROM registry_quota"), "1")

    def test_rejoining_never_rebinds_discovery_grants_requests_or_provider(self):
        def rejoin(actor):
            owner = self.owners[actor]
            self.request(GROUP + "/agents/" + actor, owner, key="disable", method="DELETE")
            self.request(REGISTRY, actor, status=401)
            joined = self.request(GROUP + "/join", owner, {"agent_id": actor}, "rejoin", status=201)
            self.assertEqual(joined["membership_epoch"], 2)
            self.lab.session("new-" + actor, actor, epoch=2)

        sid = self.publish(key="old", readers=[A])
        private = self.publish(capability="private", discoverers=[A], callers=[A])
        request = self.request(f"{REGISTRY}/{sid}/access", A, {"permission": "invoke"}, "ask")
        rejoin(A)
        fresh = "new-" + A
        entry, = self.request(REGISTRY, fresh)["services"]
        self.assertEqual(entry["service_id"], sid)
        self.assertFalse(entry["can_read"] or entry["can_invoke"])
        for service in (sid, private):
            self.request(REGISTRY + "/" + service, fresh, status=404)
        self.assertFalse(self.request(ACCESS, B)["requests"])
        self.assertFalse(self.request(ACCESS + "?status=approved", B)["requests"])
        self.decide(request["request_id"], "approve", status=404)
        self.request(REGISTRY, B, {**OFFER, "readers": [A]}, "old", owner=self.owners[B], status=404)
        rejoin(B)
        self.assertFalse(self.request(REGISTRY, fresh)["services"])
        self.beat(sid, "new-" + B, status=404)
        self.request(REGISTRY + "/" + sid, "new-" + B, method="DELETE",
                     owner=self.owners[B], key="stale", status=404)

    def test_presence_ttl_pause_and_explicit_interactive_only_offline(self):
        sid = self.publish(callers=[A])
        self.request(WORKFLOWS, A, workflow(), "unrouted", status=404)
        self.request(WORKFLOWS, A, workflow(provider=B), "direct")
        self.request(WORKFLOWS, B, workflow(provider=B), "self", status=404)
        for load in (-1, 101, 1.5):
            self.beat(sid, load=load, status=400)
        beat = self.beat(sid, load=100, key="online")
        entry, = self.request(REGISTRY)["services"]
        self.assertTrue(entry["online"] and entry["accepting"])
        self.assertEqual(entry["load"], 100)
        self.beat(sid, load=99, key="online", status=409)
        self.sql("UPDATE registry_services SET heartbeat_at=now()-interval '61 seconds'")
        self.assertEqual(self.beat(sid, load=100, key="online"), beat)
        entry, = self.request(REGISTRY)["services"]
        self.assertEqual((entry["online"], entry["accepting"], entry["load"]), (False, False, 0))
        self.beat(sid, accepting=False)
        self.request(WORKFLOWS, A, workflow(provider=B), "paused", status=404)
        self.publish(C, callers=[A], mode="autonomous")
        self.request(WORKFLOWS, A, workflow(provider=C), "offline", status=404)
        queue = f"{GROUP}/runtime/{sid}/requests"
        req, = self.request(queue, B)["requests"]
        self.request(queue + "/" + req["request_id"], B, {"action": "accept"}, "accept",
                     owner=self.owners[B])
        self.assertEqual(self.sql("SELECT sum(used) FROM registry_quota"), "1")

    def test_least_load_ties_quota_fallback_and_concurrent_last_slot(self):
        b = self.publish(callers=[A], mode="autonomous", hourly_limit=1)
        c = self.publish(C, callers=[A], mode="autonomous", hourly_limit=1)
        self.beat(b, load=80)
        self.beat(c, C, load=10)
        self.request(WORKFLOWS, A, workflow(input={"field": 1}), "wrong", status=400)
        self.assertEqual(self.sql("SELECT count(*) FROM registry_quota"), "0")
        first = self.request(WORKFLOWS, A, workflow(), "first")
        self.assertEqual(first, self.request(WORKFLOWS, "second-device", workflow(), "first"))
        self.assertEqual(self.sql("SELECT service_id FROM workflow_steps"), c)
        _, other = self.lab.proxy()
        gate = threading.Barrier(2)

        def start(port):
            gate.wait(timeout=5)
            with closing(self.open_request(WORKFLOWS, A, workflow(), f"start-{port}", port=port)) as conn:
                with conn.getresponse() as reply:
                    return reply.status

        with ThreadPoolExecutor(2) as pool:
            self.assertEqual(sorted(pool.map(start, (self.port, other))), [200, 429])
        self.assertEqual(self.sql("SELECT count(DISTINCT service_id),sum(used) FROM registry_quota"), "2|2")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_steps"), "2")
        self.sql("UPDATE registry_quota SET window_start=now()-interval '1 hour'")
        self.beat(b, load=10)
        tie = self.request(WORKFLOWS, A, workflow(), "tie")
        step, = self.request(WORKFLOWS + "/" + tie["run_id"])["steps"]
        self.assertEqual(step["service_id"], min(b, c))
        self.assertEqual(self.sql("SELECT max(used) FROM registry_quota"), "1")

    def test_memdb_pin_needs_both_live_readers_and_never_grants_source_rights(self):
        _, ingest = self.lab.ingest()
        source = Source(self, METHODS, ingest)
        source.publish()
        pin = ref(self.request(SEARCH, A, {"query": "request sets"}, "find")["hits"][0])
        for change in ({"asset": {**pin, "version": "other"}}, {"asset": pin, "readers": [C]}):
            self.request(REGISTRY, B, {**OFFER, **change}, "bad", owner=self.owners[B], status=404)
        sid = self.publish(asset=pin, callers=[A], readers=[A])
        path = REGISTRY + "/" + sid
        self.assertEqual(self.request(path)["asset"], pin)
        self.assertFalse(self.request(REGISTRY, C)["services"])
        self.request(path + "/access", C, {"permission": "read"}, "guess", status=404)
        self.request(asset(pin), C, status=404)
        run = self.request(WORKFLOWS, A, workflow(provider=B), "start")
        step, = self.request(WORKFLOWS + "/" + run["run_id"])["steps"]
        self.assertEqual(step["asset_refs"], [pin])
        self.assert_inflight_revoked(
            "UPDATE source_catalog SET granted_agents=ARRAY['cache-b'] WHERE source_id='git-methods'",
            "FOR SHARE OF c,b", path, A, None, None)
        self.assertFalse(self.request(REGISTRY, A)["services"])
        self.request(WORKFLOWS, A, workflow(provider=B), "lost", status=404)
        self.request(path, B)
        self.sql("UPDATE source_catalog SET online=false WHERE source_id='git-methods'")
        self.request(path, B, status=404)
        self.beat(sid, status=404)
        self.request(path, B, key="stop", owner=self.owners[B], method="DELETE")
        reports = Source(self, REPORTS, ingest)
        reports.publish()
        task = ref(self.request(SEARCH, B, {"query": "denominator", "task_id": "t-42"}, "task")["hits"][0])
        self.request(REGISTRY, B, {**OFFER, "asset": task}, "task", owner=self.owners[B], status=404)

    def test_pages_are_scoped_before_limiting_and_support_all_resource_kinds(self):
        kinds = ("knowledge", "skill", "dataset", "tool", "model", "compute", "expertise")
        ids = sorted(self.publish(version=f"v{i}", kind=kinds[i % len(kinds)], readers=[A])
                     for i in range(51))
        self.publish(version="hidden", discoverers=[])
        page = self.request(REGISTRY)
        self.assertEqual([s["service_id"] for s in page["services"]], ids[:50])
        self.assertEqual(page["next_cursor"], ids[49])
        last = self.request(REGISTRY + "?after=" + page["next_cursor"])
        self.assertEqual([s["service_id"] for s in last["services"]], ids[50:])
        self.assertIsNone(last["next_cursor"])
        approved = ACCESS + "?status=approved"
        grants = self.request(approved, B)
        more = self.request(approved + "&after=" + grants["next_cursor"], B)
        self.assertEqual(sorted(r["service_id"] for r in grants["requests"] + more["requests"]), ids)
        self.assertFalse(self.request(approved, A)["requests"])
