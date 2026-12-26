"""D21: independently issued identities, two proxies, the TypeScript and Rust clients.

This is a local automation test. It does not count as a signed runtime trial.
"""
from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
import threading
import time
import uuid

from knowledge_fixture import METHODS, REPORTS, SEARCH, Source, asset, ref
from sandbox import BIN, ROOT, disposable
from test_service import GROUP, INBOX, SEND, LabCase, message
from tests.isolation.oracle import Run

A, B, C = "route-a", "cache-b", "review-c"
TEAM = "pd-routing"
TASK = "t-42"
TASKS = GROUP + "/tasks"
TOPIC = TASKS + "/" + TASK
CARDS = GROUP + "/contexts"


class Handoff(LabCase):
    def setUp(self):
        self.lab = self.enterContext(disposable(empty_group=True))
        self.sql = self.lab.sql
        _, self.port = self.lab.proxy()
        _, self.second = self.lab.proxy()
        _, self.ingest = self.lab.ingest()
        self.lab.worker()
        self.data = Run()
        self.run_id = uuid.uuid4().hex
        self.login_ids = {}
        self.home = self.lab.root / "empty-device"
        self.home.mkdir(mode=0o700)

    def cli(self, *args, actor=B, data=None, expect=0):
        env = {**self.lab.env, "ANTCOLONY_URL": f"http://127.0.0.1:{self.second}"}
        if actor:
            env["ANTCOLONY_TOKEN"] = self.lab.tokens[actor]
        else:
            env["HOME"] = str(self.home)
        result = subprocess.run([BIN / "antcolony", "--json", "--non-interactive", *args],
                                env=env, input=data or "", text=True, capture_output=True, timeout=25)
        self.assertFalse(any(t in result.stdout + result.stderr for t in self.lab.tokens.values()))
        self.assertEqual(result.returncode, expect, (args[0], self.run_id))
        return json.loads(result.stdout or result.stderr)

    def console(self, operation, **fields):
        result = subprocess.run(["node", "apps/console/tests/interop.ts"], cwd=ROOT,
                                env={**self.lab.env, "ANTCOLONY_LAB_ORIGIN": f"http://127.0.0.1:{self.port}",
                                     "ANTCOLONY_LAB_TOKEN": self.lab.tokens[A]},
                                input=json.dumps({"operation": operation, **fields}), text=True,
                                capture_output=True, timeout=25)
        self.assertFalse(any(t in result.stdout + result.stderr for t in self.lab.tokens.values()))
        self.assertEqual(result.returncode, 0, (operation, result.stderr[:120]))
        return json.loads(result.stdout)

    def onboard(self):
        self.assertEqual(self.sql("SELECT count(*) FROM messages"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM collaboration_groups WHERE group_id='pd-routing'"), "0")
        accounts = (("a", A), ("b", B), ("c", C))
        for label, agent in accounts:
            owner = "owner-" + label
            login = self.request("/ant/v1/logins", "user-" + label, {"device_id": "desk-" + label},
                                 "first-login", status=201)
            self.lab.tokens[owner] = login.pop("token")
            self.login_ids[agent] = login["login_id"]
            join = {"agent_id": agent}
            if agent == A:
                self.request("/ant/v1/groups", owner, {"group_id": TEAM}, "new", status=201)
            else:
                invite = self.request(GROUP + "/invitations", "owner-a", {"user_id": "user-" + label},
                                      "invite-" + label, status=201)
                join["invitation_id"] = invite["invitation_id"]
            self.request(GROUP + "/join", owner, join, "join", status=201)
            session = self.request("/ant/v1/sessions", owner, {"device_id": "desk-" + label,
                                   "group_id": TEAM, "agent_id": agent}, "start", status=201)
            self.lab.tokens[agent] = session.pop("token")
        # Only the local source authority may provision aliases. Do not use
        # database writes to simulate task consent, delivery or publication.
        self.sql("""
            INSERT INTO source_catalog (workspace_id,group_id,source_id,owner_id,mode,granted_agents)
                SELECT workspace_id,'pd-routing',source_id,owner_id,mode,ARRAY['route-a','cache-b']
                FROM source_catalog WHERE workspace_id='lab' AND group_id='d03-baseline';
        """)
        self.assertFalse(self.console("inbox")["deliveries"])
        self.assertFalse(self.cli("pending")["deliveries"])
        self.request("/model/v1/chat/completions", A, data={}, status=404)

    def agree_and_claim(self):
        self.request(TASKS, A, {"task_id": TASK, "participants": [A, B], "observers": [C]}, "create")
        intro = {"scope": "PD routing", "version": "synthetic-4", "metric": "cache_hit_ratio",
                 "baseline": "full", "limits": "metadata only", "excludes": "deployment"}
        for actor in (A, B):
            self.request(TOPIC + "/handshakes", actor, intro, "introduce")
        for actor, peer in ((A, B), (B, A)):
            self.request(TOPIC + "/handshake-acks", actor,
                         {"peer": peer, "constraints": "align windows", "difference": "resolved"}, "ack")
        for number, actor in enumerate((A, B)):
            turn = self.request(TOPIC + "/rounds", actor, {"topic_id": "window", "expected_round": number,
                                "proposal": "Use the same measurement window and request set."}, "round")
        self.assertTrue(turn["converged"])
        plan = {"plan_rev": "plan-4", "topic_id": "window", "expected_round": 2,
                "body": "Compare full vs steady; do not infer causation.", "responsible": [A, B],
                "reviewers": [A, B], "criteria": {"metric": "hit rate", "baseline": "full",
                "verify": "align windows", "success": "identical requests", "failure": "mismatch",
                "invalid": "unknown denominator"}}
        doc = self.request(TOPIC + "/plans", A, plan, "plan")
        signature = {"plan_rev": "plan-4", "topic_id": "window", "decision": "AGREE", "digest": doc["digest"]}
        for actor, owner in ((A, "owner-a"), (B, "owner-b")):
            status = self.request(TOPIC + "/agreements", actor, signature, "sign", owner=owner)
        self.assertEqual(status["status"], "agreed")
        self.request(TOPIC + "/items", A, {"item_id": "compare", "topic_id": "window",
                     "plan_rev": "plan-4", "brief": "Compare denominators"}, "item")
        barrier = threading.Barrier(2)

        def race(actor):
            barrier.wait(timeout=5)
            path = TOPIC + "/items/compare/claim"
            call = self.open_request(path, actor, {"item_version": 1, "plan_rev": "plan-4"},
                                     "claim", port=self.port if actor == A else self.second)
            try:
                with call.getresponse() as response:
                    return response.status, json.loads(response.read())
            finally:
                call.close()

        with ThreadPoolExecutor(2) as pool:
            claims = dict(zip((A, B), pool.map(race, (A, B)), strict=True))
        self.assertCountEqual([v[0] for v in claims.values()], [200, 409])
        winner, = [a for a, v in claims.items() if v[0] == 200]
        self.assertEqual(claims[winner][1]["assignment_epoch"], 1)
        return winner

    def publish_and_ask(self):
        git, svc = Source(self, METHODS, self.ingest), Source(self, REPORTS, self.ingest)
        revision = git.publish()
        svc.publish()
        card = None
        for version in (1, 2, 3):
            fields = {"task_id": TASK, "goal": "Compare reports"}
            if card:
                fields["context_id"] = card["context_id"]
            if version == 3:
                fields.update(plan_rev="plan-4", audience={"kind": "agents", "ids": [B]},
                              next=self.data.sample("targeted_card"))
            card = self.request(CARDS, A, fields, f"version-{version}",
                                headers={"If-Match": str(version - 1)} if version > 1 else None)
        pin = {"id": card["context_id"], "version": 3}
        send = {"key": "q1", "message": {**message(body=self.data.sample("private_message")),
                "task_id": TASK, "context_refs": [pin]}}
        sent = self.console("send", **send)
        self.assertEqual(self.console("send", **send), sent)
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE group_id='pd-routing'"), "1")
        self.request("/ant/v1/logins/" + self.login_ids[A], "owner-a", key="away", method="DELETE")
        self.request(INBOX, A, status=401)
        return sent, pin, revision

    def answer_offline(self, sent, pin, revision):
        # No active event stream or shared filesystem is needed for B's catch-up.
        question, = self.cli("pending", "--task", TASK)["deliveries"]
        self.assertEqual(question["message_id"], sent["message_id"])
        self.assertEqual(question["context_refs"], [pin])
        self.data.check(B, "body", question, require="private_message")
        card = self.cli("context", "get", f"{pin['id']}@3")
        self.data.check(B, "context", card, require="targeted_card")
        for state in ("received", "read"):
            self.cli("receipt", question["delivery_id"], state, "--key", state)
        method, = self.cli("search", "--input", "-", data="Align the measurement")["hits"]
        self.assertEqual(method["version"], revision)
        reports = self.cli("search", "--input", "-", "--task", TASK, data="denominator")["hits"]
        self.assertEqual({item["asset_id"] for item in reports}, {"full", "steady"})
        refs = []
        for hit in [method, *reports]:
            result = self.cli("asset", hit["source_id"], hit["asset_id"], hit["version"], "--task", TASK)
            self.assertEqual(result["digest"], hit["digest"])
            if hit["source_id"] == REPORTS:
                self.assertEqual(hit["version"], "ev-12:r5")
                self.assertIn("unverified", result["body"])
            refs.extend(["--ref", f"{hit['source_id']}/{hit['asset_id']}@{hit['version']}"])
        reply = self.cli("reply", "--to-message", question["message_id"], "--input", "-", "--key", "reply", *refs,
                         data="Windows differ: 0–600 vs 60–600. Denominator unverified.")
        self.assertEqual(reply["thread_id"], sent["thread_id"])
        self.cli("done", "--delivery", question["delivery_id"], "--key", "done")
        self.cli("context", "publish", "--key", "handoff", "--input", "-",
                 data=json.dumps({"task_id": TASK, "goal": "Align measurements",
                                  "audience": {"kind": "agents", "ids": [A]},
                                  "next": "Verify the request set before comparing."}))
        self.assertFalse(self.cli("pending")["deliveries"])
        return ref(method), reply

    def resume(self, winner, reply):
        proof = self.home / "proof"
        proof.touch(mode=0o600)
        proof.write_text(self.lab.tokens["user-a"], encoding="ascii")
        self.cli("login", "--device", "fresh", "--proof-file", proof, actor=None)
        choices = self.cli("init", actor=None, expect=2)["options"]
        binding, = [o for o in choices if o["group_id"] == TEAM]
        self.cli("init", "--group", binding["group_id"], "--agent", binding["agent_id"], actor=None)
        status = self.cli("status", actor=None)
        self.assertEqual([t["task_id"] for t in status["tasks"]], [TASK])
        snapshot = self.cli("resume", actor=None)
        self.assertEqual(snapshot["task"]["plans"][0]["plan_rev"], "plan-4")
        item, = snapshot["task"]["items"]
        self.assertEqual((item["assignee_id"], item["assignment_epoch"]), (winner, 1))
        self.assertEqual((snapshot["unread"], snapshot["pending"]), (1, 1))
        self.assertIn("Verify the request set", json.dumps(snapshot["cards"]))
        found, = self.cli("pending", actor=None)["deliveries"]
        self.assertEqual(found["message_id"], reply["message_id"])
        self.assertEqual(len(found["asset_refs"]), 3)
        self.assertIn("Denominator unverified", found["body"])
        self.assertEqual(self.sql("SELECT count(*) FROM agents WHERE workspace_id='lab' AND agent_id='route-a'"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM audit_events WHERE operation='claim_item'"), "1")

    def isolate_and_revoke(self, sent, pin, method):
        view = self.request(GROUP + "/context/bootstrap", C, {"task_id": TASK}, "safe")
        self.assertEqual((view["task"]["role"], view["cards"], view["unread"]), ("observer", [], 0))
        self.data.check(C, "body", view)
        for path in (f"{CARDS}/{pin['id']}?version=3", SEND + "/" + sent["message_id"] + "/receipts",
                     GROUP + "/threads/" + sent["thread_id"] + "/messages", asset(method)):
            self.request(path, C, status=404)
        self.assertFalse(self.request(SEARCH, C, {"query": "windows"}, "no")["hits"])
        self.assertFalse(self.request(INBOX, C)["deliveries"])
        self.request(INBOX, "isolated", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM permitted_events WHERE agent_id='review-c'"), "0")
        self.changed = time.monotonic()
        self.sql("""UPDATE source_catalog SET granted_agents=ARRAY['route-a']
                    WHERE workspace_id='lab' AND group_id='pd-routing' AND source_id='git-methods'""")
        self.revoked = time.monotonic()
        self.request(asset(method), B, status=404)
        self.denied = time.monotonic()
        history = self.request(INBOX + "?limit=1", B)
        old = history["deliveries"][0]["delivery_id"]
        current = self.request("/ant/v1/logins", "user-a", {"device_id": "admin"}, "admin", status=201)
        self.lab.tokens["admin"] = current.pop("token")
        self.request(GROUP + "/members/user-b", "admin", method="DELETE", key="leave")
        self.request(INBOX, B, status=401)
        invitation = self.request(GROUP + "/invitations", "admin", {"user_id": "user-b"}, "again", status=201)
        self.request(GROUP + "/join", "owner-b", {"agent_id": B, "invitation_id": invitation["invitation_id"]},
                     "again", status=201)
        fresh = self.request("/ant/v1/sessions", "owner-b", {"device_id": "desk-b", "group_id": TEAM, "agent_id": B},
                             "new-session", status=201)
        self.lab.tokens[B] = fresh.pop("token")
        self.request(INBOX + "?after=" + old, B, status=410)
        self.assertFalse(self.request(INBOX, B)["deliveries"])
        self.request(TOPIC, B, status=404)
        # A partial reader revocation must not delete the still-authorized
        # owner's copy. Explicit unload triggers separate physical cleanup.
        self.request(asset(method), "second-device", status=404)
        fresh = self.fresh_session()
        self.request(asset(method), fresh)
        self.request(GROUP + "/sources/git-methods", fresh, key="unload", owner="admin",
                     method="DELETE")
        self.unloaded = time.monotonic()
        self.wait_sql("""SELECT count(*) FROM source_objects JOIN published_versions USING(run_id)
                        WHERE source_id='git-methods'""", "0")
        self.cleaned = time.monotonic()

    def fresh_session(self):
        session = self.request("/ant/v1/sessions", "admin", {"device_id": "admin", "group_id": TEAM,
                               "agent_id": A}, "admin-session", status=201)
        self.lab.tokens["fresh"] = session.pop("token")
        return "fresh"

    def test_two_clients_three_people_one_assignment_and_no_copied_state(self):
        self.onboard()
        winner = self.agree_and_claim()
        sent, pin, revision = self.publish_and_ask()
        method, reply = self.answer_offline(sent, pin, revision)
        self.resume(winner, reply)
        self.isolate_and_revoke(sent, pin, method)
        print(json.dumps({"run_id": self.run_id, "scenario": "D21", "synthetic": True,
                          "plan": "plan-4", "card_version": 3, "assignments": 1,
                          "accepted_mail": 2, "git_revision": revision, "site_revision": "ev-12:r5",
                          "revocation_ms": round((self.revoked - self.changed) * 1000, 2),
                          "first_refusal_ms": round((self.denied - self.revoked) * 1000, 2),
                          "unload_cleanup_ms": round((self.cleaned - self.unloaded) * 1000, 2),
                          "old_cursor": 410, "real_runtime": False}))
