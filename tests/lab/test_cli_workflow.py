"""Rust CLI, read-only stdio tools and notify-only bell on the disposable lab."""

import json
import subprocess
import time

from sandbox import BIN, ROOT, stop_process
from test_service import LabCase


GROUP, TASK = "pd-routing", "t-42"
AGENTS = {"a": "route-a", "b": "cache-b", "c": "review-c"}
CLI = [BIN / "agentant", "--json", "--non-interactive"]


class CliWorkflow(LabCase):
    def setUp(self):
        super().setUp()
        self.env = {**self.lab.env, "AGENTANT_URL": f"http://127.0.0.1:{self.port}"}
        self.store = self.lab.root / ".agentant"
        self.logins, self.sessions = {}, {}

    def credentials(self):
        values = set(self.lab.tokens.values())
        for path in self.store.glob("*.json"):
            for p in json.loads(path.read_text(encoding="utf-8"))["profiles"]:
                values.add(p["login"]["token"])
                values.update(s["token"] for s in p["sessions"])
        return values

    def cli(self, actor, *args, owner=False, body=None, status=0, stream=False):
        flags = [] if actor is None else ["--session", self.sessions[actor]]
        if owner:
            flags.extend(["--confirm-owner", self.logins[actor]])
        if body is not None and not stream:
            args = (*args, "--input", "-")
        if body is not None and not isinstance(body, str):
            body = json.dumps(body)
        secrets = self.credentials()
        proc = subprocess.run([*CLI, *flags, *args], input=body or "", env=self.env, cwd=ROOT,
                              capture_output=True, text=True, timeout=15)
        text = proc.stdout + proc.stderr
        # Never print captured credentials, payloads, or the full command on failure.
        self.assertFalse(any(t in text for t in secrets | self.credentials()))
        self.assertEqual(proc.returncode, status, f"Unexpected exit for {args[0]}")
        self.assertFalse(proc.stdout and proc.stderr)
        if stream:
            self.assertFalse(proc.stderr)
            return [json.loads(line) for line in proc.stdout.splitlines()]
        return json.loads(text)

    def login(self, actor):
        label = "user-" + actor
        path = self.lab.root / label
        path.touch(mode=0o600)
        path.write_text(self.lab.tokens[label], encoding="ascii")
        self.logins[actor] = self.cli(None, "login", "--device", "desk-" + actor, "--proof-file",
                                     path, "--key", "login-" + actor)["login_id"]

    def init(self, actor):
        if actor not in self.logins:
            self.login(actor)
        info = self.cli(None, "init", "--login", self.logins[actor], "--agent", AGENTS[actor],
                        "--group", GROUP, "--key", "desk-" + actor)
        self.sessions[actor] = info["session_id"]
        return info

    def personal_export(self):
        export = self.lab.root / "local-notes"
        export.touch(mode=0o600)
        row = {"id": "window", "project": "pd", "revision": "r1", "at": 100,
               "parts": [{"summary": "Compare steady windows."}, {"private": "hidden fragment"},
                         {"tool": {"stdout": "hidden output"}}, {"summary": "Authorization: hidden"},
                         {"summary": "Check request sets."}]}
        others = [{"id": "other", "project": "ops", "revision": "r1", "at": 100,
                   "parts": [{"summary": "hidden project"}]},
                  {"id": "old", "project": "pd", "revision": "r1", "at": 99,
                   "parts": [{"summary": "Old note"}]}]
        doc = {"format": 1, "source": "lab-history", "entries": [row, *others]}
        export.write_text(json.dumps(doc))
        pin = {**{k: row[k] for k in ("project", "id", "revision")}, "source": doc["source"],
               "workspace_id": "lab", "group_id": GROUP, "owner_id": "user-a", "agent_id": AGENTS["a"],
               "membership_epoch": 1}
        return export, doc, pin

    def test_personal_find_and_preview_work_offline_and_skip_unselected_text(self):
        export, doc, pin = self.personal_export()
        self.env.update(AGENTANT_URL="not-an-origin", AGENTANT_TOKEN="invalid credential")
        find = ("local-memory", "find", "--export", export)
        selected = {"project": "pd", "since": 100, "until": 101}
        self.assertEqual(self.cli(None, *find, body=selected)["hits"],
                         [{"id": "window", "revision": "r1", "at": 100}])
        self.assertEqual(self.cli(None, *find, body={**selected, "query": "hidden"})["hits"], [])
        hit, = self.cli(None, *find, body={**selected, "query": "sets"})["hits"]
        self.assertEqual(hit["excerpt"], "Check request sets.")
        self.cli(None, *find, body={**selected, "until": 100}, status=2)
        preview = ("local-memory", "preview", "--export", export)
        local = self.cli(None, *preview, body=pin)
        self.assertNotIn("hidden", json.dumps(local))
        self.assertEqual(local["preview"]["omitted"], 3)
        self.assertFalse(self.store.exists())
        self.cli(None, *preview, "--server", f"http://127.0.0.1:{self.port}", body=pin, status=2)
        self.cli(None, *preview, body={**pin, "revision": "missing"}, status=2)
        self.cli(None, *preview, body={**pin, "path": "arbitrary"}, status=2)
        export.chmod(0o644)
        self.cli(None, *find, body=selected, status=2)
        export.chmod(0o600)
        doc["entries"].append(doc["entries"][0])
        export.write_text(json.dumps(doc))
        self.cli(None, *preview, body=pin, status=2)
        self.assertEqual(self.sql("SELECT count(*) FROM library_memories"), "0")

    def test_personal_import_binds_content_owner_and_revision_and_checks_readback(self):
        self.init("a")
        self.init("b")
        export, doc, pin = self.personal_export()
        preview = ("local-memory", "preview", "--export", export)
        before = self.cli(None, *preview, body=pin)
        save = ("memory", "import", "--export", export, "--digest", before["digest"])
        self.cli("a", *save, body=pin, status=3)
        self.cli("b", *save, body=pin, owner=True, status=3)
        self.cli("a", *save, body={**pin, "group_id": "isolated-lab"}, owner=True, status=2)
        parts = doc["entries"][0]["parts"]
        parts.append({"summary": "Changed after preview."})
        export.write_text(json.dumps(doc))
        self.cli("a", *save, body=pin, owner=True, status=2)
        self.assertFalse(self.cli("a", "memory", "list", owner=True)["memories"])
        changed = self.cli(None, *preview, body=pin)
        parts.pop()
        export.write_text(json.dumps(doc))
        receipt = self.cli("a", *save, body=pin, owner=True)
        self.assertTrue(receipt["committed"] and receipt["verified"])
        self.assertEqual(receipt["key"], before["preview"]["key"])
        self.assertEqual(receipt, self.cli("a", *save, body=pin, owner=True))
        note = self.cli("a", "memory", "get", receipt["id"], owner=True)
        self.assertEqual((note["scope"], note["body"]), ("private", "Compare steady windows.\nCheck request sets."))
        self.cli("b", "memory", "get", receipt["id"], owner=True, status=4)
        parts.append({"summary": "Changed after preview."})
        export.write_text(json.dumps(doc))
        self.cli("a", *save[:-1], changed["digest"], body=pin, owner=True, status=4)
        self.assertEqual(self.sql("SELECT count(*) FROM library_memories"), "1")
        self.cli("a", "memory", "forget", receipt["id"], "--if-match", "1", "--key", "forget", owner=True)
        parts.pop()
        export.write_text(json.dumps(doc))
        replay = self.cli("a", *save, body=pin, owner=True, status=6)
        self.assertEqual((replay["id"], replay["verified"]), (receipt["id"], False))
        self.assertFalse(self.cli("a", "memory", "list", owner=True)["memories"])

    def test_discovery_shared_home_explicit_proof_and_recovery(self):
        self.login("a")
        self.assertEqual(self.cli(None, "whoami")["next"], "init")
        before = self.sql("SELECT count(*) FROM sessions")
        choose = self.cli(None, "init", status=2)
        self.assertEqual(choose["code"], "selection_required")
        self.assertEqual({c["group_id"] for c in choose["options"]}, {GROUP, "isolated-lab"})
        self.assertEqual(before, self.sql("SELECT count(*) FROM sessions"))
        first = self.init("a")
        self.assertEqual(first["session_id"], self.init("a")["session_id"])
        self.init("b")
        self.assertEqual(self.cli(None, "status", status=2)["code"], "selection_required")
        for actor in ("a", "b"):
            self.assertEqual(self.cli(actor, "whoami")["agent_id"], AGENTS[actor])
            self.assertEqual(self.cli(actor, "status")["pending"], 0)
            self.assertEqual(self.cli(actor, "resume")["task_id"], TASK)
        self.assertFalse(self.cli("a", "doctor")["wake"])
        self.cli("a", "task", "get", "../me", status=2)
        self.cli("a", "source", "register", "--key", "unsafe", owner=True,
                 body={"headers": {"Authorization": "forbidden"}}, status=2)
        self.cli("a", "task", "create", "--key", "bad", body='{"goal":"malformed', status=2)
        query = self.lab.root / "private-query"
        query.touch(mode=0o600)
        query.write_text("baseline", encoding="utf-8")
        self.assertFalse(self.cli("b", "search", "--input", query)["hits"])
        query.chmod(0o644)
        self.cli("b", "search", "--input", query, status=2)
        resolve = ("resolve", "action", "create_task", "tasks", "--key", "new")
        self.assertEqual(self.cli("a", *resolve, status=6), {"status": "unknown"})
        create = {"task_id": "t-cli", "participants": ["route-a", "cache-b"], "observers": ["review-c"]}
        self.cli("a", "task", "create", "--key", "new", body={**create, "agent_id": "cache-b"}, status=2)
        self.cli("a", "task", "create", "--key", "new", body=create)
        self.assertEqual(self.cli("a", *resolve), {"status": "committed"})
        for suffix in ((), ("--task", "not-a-task")):
            choices = self.cli("a", "resume", *suffix, status=2)
            self.assertEqual([x["task_id"] for x in choices["options"]], [TASK, "t-cli"])
            self.assertNotIn("body", json.dumps(choices))
        self.assertEqual(self.cli("a", "resume", "--task", TASK)["task"]["task_id"], TASK)
        self.assertEqual(self.sql("SELECT count(*) FROM agreements"), "0")
        decision = {"topic_id": "w", "plan_rev": "v1", "digest": "0" * 64, "decision": "AGREE"}
        self.cli("a", "task", "agree", TASK, "--key", "not-an-owner", body=decision, status=3)
        self.cli("a", "task", "agree", TASK, "--key", "forged", owner=True,
                 body={**decision, "owner_id": "user-b"}, status=2)
        register = ("source", "register", "--key", "methods")
        data = {"source_id": "git-methods", "readers": ["route-a", "cache-b"]}
        self.cli("a", *register, body=data, status=3)
        self.cli("a", *register, "--confirm-owner", self.logins["b"], body=data, status=3)
        self.cli("a", *register, owner=True, body=data)
        preview = self.cli("a", "source", "preview", "git-methods", "--key", "preview", owner=True)
        result = self.cli("a", "source", "manifest", "git-methods", preview["preview_id"], owner=True)
        self.assertEqual(result["state"], "queued")
        self.assertFalse(self.cli("b", "search", "--source", "git-methods", body="baseline")["hits"])
        self.cli("a", "source", "revoke", "git-methods", "--key", "withdraw", owner=True)
        self.assertFalse(self.cli("a", "source", "list")["sources"])

    def test_plan_votes_and_exceptional_handoff_are_separate_owner_actions(self):
        self.init("a")
        self.init("b")
        task, item = "t-new", "window-check"
        participants = ["route-a", "cache-b"]
        self.cli("a", "task", "create", "--key", "task", body={"task_id": task, "participants": participants})
        intro = {"version": "v1", "baseline": "before", "metric": "hit rate",
                 "limits": "steady requests", "excludes": "deployment"}
        for actor in ("a", "b"):
            self.cli(actor, "task", "handshake", task, "--key", "intro", body={**intro, "scope": AGENTS[actor]})
        for actor, peer in (("a", "cache-b"), ("b", "route-a")):
            self.cli(actor, "task", "handshake-ack", task, "--key", "ack",
                     body={"peer": peer, "constraints": "Exclude warmup", "difference": "resolved"})
        topic = {"topic_id": "window"}
        for n, actor in enumerate(("a", "b")):
            self.cli(actor, "task", "round", task, "--key", "round",
                     body={**topic, "expected_round": n, "proposal": "Same interval"})
        criteria = {"metric": "hit rate", "baseline": "before", "verify": "compare request sets",
                    "success": "same requests", "failure": "different samples", "invalid": "missing trace"}
        plan = {**topic, "plan_rev": "v1"}
        result = self.cli("a", "task", "plan", task, "--key", "publish",
                          body={**plan, "expected_round": 2, "body": "Same interval\n", "criteria": criteria,
                                "responsible": participants, "reviewers": participants})
        vote = {**plan, "digest": result["digest"], "decision": "AGREE"}
        for actor, status in (("a", "pending"), ("b", "agreed")):
            self.assertEqual(self.cli(actor, "task", "get", task)["plans"][0]["digest"], result["digest"])
            reply = self.cli(actor, "task", "agree", task, "--key", "agree", owner=True, body=vote)
            self.assertEqual(reply["status"], status)
        self.cli("a", "task", "item", task, "--key", "item", body={**plan, "brief": "Compare", "item_id": item})
        claim = self.cli("a", "claim", GROUP, task, item, "--plan-rev", "v1", "--item-version", "1", "--key", "mine")

        def fence(receipt):
            return {k: receipt[k] for k in ("item_version", "assignment_epoch")}

        pause = self.cli("a", "item", "suspend", task, item, "--key", "stop", owner=True,
                         body={**fence(claim), "reason": "Lost the request"})
        accounting = {**fence(pause), "reason": "Check the queue", "checked_work": "Not dispatched",
                      "external_ids": ["op-1"], "outcome": "safe_to_resume", "evidence": []}
        pending = self.cli("a", "item", "reassignment", task, item, "--key", "check", owner=True, body=accounting)
        review = {**fence(pending), "handoff_id": pending["handoff_id"], "reason": "Verified the queue"}
        force = ("item", "force-release", task, item, "--key", "review")
        self.cli("a", *force, body=review, owner=True, status=3)
        self.assertEqual(self.cli("b", *force, body=review, owner=True)["status"], "available")
        self.assertIsNone(self.cli("b", "task", "get", task)["items"][0]["assignee_id"])

    def test_exact_cards_mail_and_explicit_receipts(self):
        for actor in AGENTS:
            self.init(actor)
        data = {"task_id": TASK, "goal": "Compare samples", "audience": {"kind": "agents", "ids": ["cache-b"]}}
        published = self.cli("a", "context", "publish", "--key", "card", body=data)
        card = published["context_id"]
        self.cli("a", "context", "publish", "--if-match", "2", "--key", "stale",
                 body={**data, "context_id": card}, status=4)
        self.assertEqual(self.cli("b", "context", "get", card + "@1")["version"], 1)
        self.cli("c", "context", "get", card + "@1", status=4)
        ask = ("ask", "cache-b", "--context", card + "@1", "--task", TASK, "--key", "question")
        sent = self.cli("a", *ask, body="Same interval?")
        self.assertEqual(self.cli("a", *ask, body="Same interval?"), sent)
        self.cli("a", *ask, body="Changed", status=4)
        self.assertFalse(self.cli("c", "pending")["deliveries"])
        self.cli("c", "thread", sent["thread_id"], status=4)
        page = self.cli("b", "inbox")
        self.cli("b", "offset", "--key", "saved",
                 body={"view_id": page["view_id"], "next_cursor": page["offset_cursor"]})
        self.assertFalse(self.cli("b", "inbox")["deliveries"])
        row, = self.cli("b", "pending", "--task", TASK)["deliveries"]
        self.assertEqual(row["context_refs"], [{"id": card, "version": 1}])
        self.assertEqual(row["message_id"], sent["message_id"])
        delivery = row["delivery_id"]
        check = ("bell", "who", "--message", row["message_id"])
        self.assertIsNone(self.cli("b", *check)["last_received_at"])
        self.cli("b", "done", "--delivery", delivery, "--key", "too-early", status=4)
        for state in ("received", "read"):
            self.assertEqual(self.cli("b", "receipt", delivery, state, "--key", state)["state"], state)
        self.assertGreater(self.cli("b", *check)["last_received_at"], 0)
        self.cli("a", *check, status=4)  # The sender cannot treat B's receipt as its own.
        reply = self.cli("b", "reply", "--to-message", row["message_id"], "--key", "reply",
                         body="Verify request sets")
        self.assertEqual(reply["thread_id"], sent["thread_id"])
        snapshot = self.cli("b", "resume")
        self.assertEqual((snapshot["unread"], snapshot["pending"]), (0, 1))
        self.cli("b", "done", "--delivery", delivery, "--key", "done")
        self.assertFalse(self.cli("b", "pending")["deliveries"])
        states = self.cli("a", "receipts", sent["message_id"])["receipts"]
        self.assertEqual([s["state"] for s in states], ["done"])

    def test_mcp_and_bell_do_not_acknowledge_or_switch_scope(self):
        self.lab.worker()
        self.init("a")
        self.init("b")
        self.cli("a", "bell", "send", "cache-b", "--key", "bell", body="Synthetic private letter")
        event = self.cli("b", "bell", "wait", "--once")
        self.assertEqual(set(event), {"event_id", "type", "schema_version", "position"})
        self.assertEqual(event["type"], "inbox.updated")
        poll = self.cli("b", "antbell", "wait", "--once", "--poll")
        self.assertEqual(poll, {"schema_version": 1, "type": "inbox.pending", "mode": "poll"})
        self.assertFalse(self.cli("b", "bell", "who")["listening"])
        wait = subprocess.Popen([*CLI, "--session", self.sessions["b"], "bell", "wait",
                                 "--last-event-id", event["event_id"]], cwd=ROOT, env=self.env,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.addCleanup(stop_process, wait)
        self.addCleanup(wait.stderr.close)
        deadline = time.monotonic() + 5
        while not self.cli("b", "bell", "who")["listening"]:
            self.assertIsNone(wait.poll())
            self.assertLess(time.monotonic(), deadline)
            time.sleep(0.05)
        self.assertFalse(self.cli("a", "bell", "who")["listening"])
        self.cli("b", "bell", "bye")
        output, errors = wait.communicate(timeout=5)
        self.assertFalse(output or errors)
        self.assertEqual(wait.returncode, 0)
        self.assertFalse(self.cli("b", "bell", "who")["listening"])

        def request(number, method, **params):
            return {"jsonrpc": "2.0", "id": number, "method": method, "params": params}

        self.cli("b", "mcp", owner=True, status=2)
        messages = [request(1, "initialize", protocolVersion="2025-06-18", capabilities={}),
                    {"jsonrpc": "2.0", "method": "notifications/initialized"},
                    request(2, "tools/list"), request(3, "tools/call", name="mail_inbox", arguments={}),
                    request(4, "tools/call", name="mail_send", arguments={}),
                    request(5, "tools/call", name="mail_inbox", arguments={"agent_id": "route-a"}),
                    request(6, "tools/call", name="task_get", arguments={"task_id": "../me"}),
                    request(7, "tools/call", name="group_members", arguments={"path": "/tmp/probe"}),
                    request(8, "tools/call", name="task_get", arguments={"task_id": TASK})]
        rpc = self.cli("b", "mcp", stream=True, body="".join(json.dumps(m) + "\n" for m in messages))
        self.assertEqual([v["id"] for v in rpc], list(range(1, 9)))
        self.assertEqual(rpc[0]["result"]["serverInfo"]["name"], "agentant-read-only")
        tools = rpc[1]["result"]["tools"]
        self.assertEqual({t["name"] for t in tools}, {"group_members", "mail_inbox", "task_list",
                         "task_get", "context_get", "knowledge_search", "asset_read"})
        self.assertTrue(all(t["annotations"]["readOnlyHint"] for t in tools))
        page = json.loads(rpc[2]["result"]["content"][0]["text"])
        self.assertEqual(page["deliveries"][0]["state"], "queued")
        self.assertTrue(all(r["error"]["code"] == -32602 for r in rpc[3:7]))
        self.assertFalse(rpc[7]["result"]["isError"])
        self.assertEqual(self.cli("b", "pending")["deliveries"][0]["state"], "queued")
        self.assertEqual(self.sql("SELECT count(*) FROM messages"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM device_offsets"), "0")

    def test_skill_requires_independent_review_lock_and_inert_private_download(self):
        self.init("a")
        self.init("b")
        data = {"kind": "skill", "name": "Window", "trigger": "Compare samples",
                "body": "Use the same interval.", "verification": "Check requests.",
                "counterexample": "Different samples.", "audience": ["route-a", "cache-b"],
                "reviewer": "cache-b", "allow_bind": True, "allow_install": True,
                "resources": [{"path": "limits.txt", "body": "Check warmup."}]}
        draft = self.cli("a", "library", "draft", "--key", "draft", owner=True, body=data)
        revision = {k: draft[k] for k in ("asset_id", "version")}
        self.cli("a", "library", "review", "--key", "submit", owner=True, body={**revision, "action": "submit"})
        view = self.cli("b", "library", "candidate", revision["asset_id"], revision["version"], owner=True)
        self.cli("b", "library", "review", "--key", "approve", owner=True,
                 body={**revision, "action": "approve", "review_digest": view["review_digest"]})
        pin = {"asset": {"source_id": "library", **revision}, "digest": view["digest"]}
        self.cli("b", "skill", "bind", "--key", "bind", owner=True, body={**pin, "action": "bind"})
        locked = {**pin, "task_id": TASK}
        download = ("skill", "install", "--key", "download")
        self.cli("b", *download, owner=True, body=locked, status=3)
        self.cli("b", "skill", "bind", "--key", "lock", owner=True, body={**locked, "action": "lock"})
        self.cli("b", *download, body=locked, status=3)
        self.cli("b", *download, owner=True, body={**locked, "path": "../probe"}, status=2)
        self.assertFalse(list(self.store.glob("read-only-*")))
        installed = self.cli("b", *download, owner=True, body=locked)
        self.assertFalse(installed["executable"])
        folder = self.store / installed["installation_id"]
        self.assertEqual(folder.stat().st_mode & 0o777, 0o700)
        self.assertEqual({f.name for f in folder.iterdir()}, {"SKILL.md", "limits.txt"})
        self.assertTrue(all(f.stat().st_mode & 0o777 == 0o600 for f in folder.iterdir()))
        self.assertTrue((folder / "SKILL.md").read_text() == data["body"])
