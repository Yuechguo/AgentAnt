"""Opt-in CLI listener. Only the disposable PG16 lab and its loopback proxies."""

from contextlib import closing
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import selectors
import subprocess
import threading
import uuid

from sandbox import BIN, ROOT, stop_process
from test_service import EVENTS, GROUP, INBOX, SEND, LabCase, message


CLI = BIN / "agentant"
POLICY = json.loads((ROOT / "examples/online/policy.json").read_text(encoding="utf-8"))
REQUEST, ANSWER = (POLICY["rules"][0][field] for field in ("request", "answer"))
UNTRUSTED = "untrusted-body-marker"


class Online(LabCase):
    def bind(self, port=None):
        self.env = {**self.lab.env, "AGENTANT_URL": f"http://127.0.0.1:{port or self.port}"}
        self.lab.export_fixture("user-b")
        self.login = self.cli("login", "--device", "desk", "--proof-file",
                              self.lab.root / "user-b")["login_id"]
        self.sid = self.cli("--login", self.login, "init", "--group", "pd-routing",
                            "--agent", "cache-b")["session_id"]
        self.path = self.lab.root / "online.json"
        self.path.touch(mode=0o600)
        self.configure()
        self.args = ("--session", self.sid, "online", "--input", self.path)

    def configure(self, **changes):
        self.path.write_text(json.dumps({**POLICY, **changes}), encoding="utf-8")

    def approve(self):
        # Test-only equivalent of the independent, restricted E08 provisioner.
        sid = uuid.UUID(self.sid)
        self.sql(f"""
            INSERT INTO mail_automation (workspace_id,group_id,agent_id,membership_epoch,owner_id,
                policy_rev,sender_id,sender_epoch,runtime_sessions,tools_restricted,replay_safe,
                max_rounds,hourly_calls,hourly_units,units_per_call,expires_at)
            SELECT workspace_id,group_id,agent_id,membership_epoch,'user-b',1,'route-a',1,
                   ARRAY[session_id],true,true,1,6,6,1,expires_at
              FROM sessions WHERE session_id='{sid}';
        """)

    def safe(self, text):
        secrets = set(self.lab.tokens.values()) | {REQUEST, ANSWER, UNTRUSTED, '"token"'}
        for path in (self.lab.root / ".agentant").glob("*.json"):
            for profile in json.loads(path.read_text())["profiles"]:
                secrets.add(profile["login"]["token"])
                secrets.update(s["token"] for s in profile["sessions"])
        self.assertFalse(any(secret in text for secret in secrets), "private listener output")

    def cli(self, *args, status=0, stdin=""):
        proc = subprocess.run([CLI, *args], cwd=ROOT, env=self.env, input=stdin,
                              text=True, capture_output=True, timeout=20)
        text = proc.stdout + proc.stderr
        self.safe(text)
        self.assertEqual(proc.returncode, status)
        self.assertFalse(proc.stdout and proc.stderr)
        return json.loads(text)

    def start(self, *extra):
        proc = subprocess.Popen([CLI, *self.args, *extra], cwd=ROOT, env=self.env,
                                stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                                stderr=subprocess.PIPE, bufsize=0)
        self.addCleanup(stop_process, proc)
        self.addCleanup(proc.stderr.close)
        return proc

    def report(self, proc):
        with selectors.DefaultSelector() as ready:
            ready.register(proc.stdout, selectors.EVENT_READ)
            self.assertTrue(ready.select(15), "no listener report")
        line = proc.stdout.readline().decode("utf-8")
        self.safe(line)
        self.assertTrue(line, "listener exited early")
        return json.loads(line)

    def ask(self, key, actor="route-a", **fields):
        return self.request(SEND, actor, {**message(body=REQUEST), **fields}, key, status=201)

    def test_offline_pagination_exact_private_roots_and_no_reply_loop(self):
        self.bind()
        self.approve()
        # The only eligible question is beyond the first 50 pending deliveries.
        for i in range(50):
            self.ask(f"ignored-{i}", type="info")
        self.ask("other-sender", "review-c")
        self.ask("not-exact", body=REQUEST + "\n")
        marker = self.lab.root / "must-not-exist"
        self.ask("not-a-command", body=f"{UNTRUSTED}; touch {marker}")
        for kind in ("answer", "ack", "note"):
            self.ask(kind, type=kind)
        self.ask("group", target={"kind": "group", "id": "pd-routing"})
        self.ask("task", target={"kind": "task", "id": "t-42"})
        card = self.request(GROUP + "/contexts", data={
            "task_id": "t-42", "goal": UNTRUSTED, "audience": {"kind": "agents", "ids": ["cache-b"]},
        }, key="card")
        self.ask("context", task_id="t-42", context_refs=[{"id": card["context_id"], "version": 1}])
        outgoing = self.request(SEND, "cache-b", message("route-a", "earlier"), "out", status=201)
        self.ask("reply", reply_to=outgoing["message_id"])
        self.ask("followup", thread_id=outgoing["thread_id"])
        original = self.ask("eligible")
        result = self.cli(*self.args, "--once")
        self.assertTrue(result["complete"])
        self.assertEqual((result["scanned"], result["answered"]), (62, 1))
        self.assertFalse(marker.exists())
        self.assertEqual(self.sql("""
            SELECT state,count(*) FROM deliveries WHERE agent_id='cache-b' GROUP BY state ORDER BY state
        """), "done|1\nqueued|61")
        self.assertEqual(self.sql("SELECT count(*) FROM device_offsets"), "0")
        reply, = [d for d in self.request(INBOX)["deliveries"] if d["type"] == "answer"]
        self.assertEqual((reply["from_agent_id"], reply["target"], reply["reply_to"], reply["thread_id"]),
                         ("cache-b", {"kind": "agent", "id": "route-a"},
                          original["message_id"], original["thread_id"]))
        self.assertTrue(reply["body"] == ANSWER)
        self.assertEqual((reply["asset_refs"], reply["context_refs"]), ([], []))
        self.request(GROUP + "/threads/" + original["thread_id"] + "/messages", "review-c", status=404)
        self.assertEqual(self.cli(*self.args, "--once")["answered"], 0)
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE from_agent_id='cache-b' AND kind='answer'"), "1")

    def test_term_restart_catches_up_but_leaves_manual_answers_and_pins_pending(self):
        self.bind()
        self.approve()

        def run_and_stop():
            listener = self.start()
            report = self.report(listener)
            self.assertEqual(report["source"], "startup")
            listener.terminate()
            out, err = listener.communicate(timeout=5)
            self.safe((out + err).decode())
            self.assertEqual(listener.returncode, 0)
            return report["answered"]

        self.assertEqual(run_and_stop(), 0)
        a, b = self.lab.owner("a"), self.lab.owner("b")
        draft = {"kind": "method", "name": "Windows", "body": UNTRUSTED,
                 "verification": "Check boundaries", "counterexample": "Warmup included",
                 "audience": ["route-a", "cache-b"], "reviewer": "cache-b"}
        created = self.request(GROUP + "/assets/drafts", data=draft, key="draft", owner=a)
        pin = {k: created[k] for k in ("asset_id", "version")}
        reviews = GROUP + "/reviews"
        self.request(reviews, data={**pin, "action": "submit"}, key="submit", owner=a)
        review = self.request(f"{reviews}/{pin['asset_id']}/versions/{pin['version']}", "cache-b", owner=b)
        self.request(reviews, "cache-b", {**pin, "action": "approve", "review_digest": review["review_digest"]},
                     "approve", owner=b)
        pinned = self.ask("pinned", asset_refs=[{"source_id": "library", **pin}])
        manual = self.ask("manual")
        self.request(SEND, "cache-b", {**message("route-a", ANSWER), "type": "answer",
                                      "reply_to": manual["message_id"]}, "human", status=201)
        self.ask("offline")
        self.assertEqual(run_and_stop(), 1)
        pending = self.request(INBOX + "?pending=true", "cache-b")["deliveries"]
        self.assertEqual([(d["message_id"], d["state"]) for d in pending],
                         [(s["message_id"], "queued") for s in (pinned, manual)])
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "1")

    def test_missing_stream_periodic_catchup_reconnect_replay_live_event_and_revocation(self):
        # Hold the sole subscription so the CLI must initially rely on pending.
        _, port = self.lab.proxy(AGENTANT_SSE_MAX_STREAMS="1")
        self.bind(port)
        self.approve()
        with closing(self.open_request(EVENTS, "cache-b", port=port, headers={"Connection": "close"})) as conn:
            with conn.getresponse() as stream:
                self.assertEqual(stream.status, 200)
                listener = self.start()
                self.assertFalse(self.report(listener)["listening"])
                self.ask("no-signal")
                report = self.report(listener)
                self.assertEqual((report["source"], report["answered"]), ("periodic", 1))
        self.assertEqual(self.report(listener)["source"], "reconnect")
        replay = self.report(listener)
        self.assertEqual((replay["source"], replay["answered"]), ("event", 0))
        self.lab.worker()
        self.ask("live")
        live = self.report(listener)
        self.assertEqual((live["source"], live["answered"]), ("event", 1))
        # Revoke elsewhere, retaining the stale local credential for this test.
        self.request("/ant/v1/sessions/" + self.sid, self.lab.owner("b"), key="off", method="DELETE")
        out, err = listener.communicate(timeout=10)
        self.safe((out + err).decode())
        self.assertEqual(listener.returncode, 3)
        self.ask("after-revocation")
        self.cli(*self.args, "--once", status=3)
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE agent_id='cache-b' AND state='queued'"), "1")

    def test_dropped_commit_reply_then_crash_before_done_recovers_without_resending(self):
        # Drop only after PG commits. Stop the process with the final receipt
        # still outside the real Proxy, so restart must recover from 'read'.
        backend = self.port
        attempts = []
        paused, release = threading.Event(), threading.Event()

        class Faults(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def forward(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                if self.path.endswith("/receipts") and json.loads(body)["state"] == "done" and not paused.is_set():
                    paused.set()
                    release.wait(12)
                    return
                headers = {k: self.headers[k] for k in ("Authorization", "Content-Type", "Idempotency-Key")
                           if k in self.headers}
                with closing(HTTPConnection("127.0.0.1", backend, timeout=10)) as conn:
                    conn.request(self.command, self.path, body or None, headers)
                    with conn.getresponse() as response:
                        data = response.read()
                        if self.command == "POST" and self.path.endswith("/processing") and response.status == 200:
                            attempts.append((self.headers["Idempotency-Key"], hashlib.sha256(body).digest()))
                            if len(attempts) == 1:
                                return
                        self.send_response(response.status)
                        self.send_header("Content-Type", "application/json")
                        self.end_headers()
                        self.wfile.write(data)

            do_GET = do_POST = forward

        edge = self.enterContext(HTTPServer(("127.0.0.1", 0), Faults))
        thread = threading.Thread(target=edge.serve_forever, args=(0.05,))
        thread.start()
        self.addCleanup(thread.join)
        self.addCleanup(edge.shutdown)
        self.addCleanup(release.set)
        self.bind(edge.server_port)
        self.approve()
        self.ask("crash")
        proc = self.start("--once")
        self.assertTrue(paused.wait(12))
        proc.kill()
        out, err = proc.communicate(timeout=5)
        self.safe((out + err).decode())
        release.set()
        self.assertEqual((len(attempts), len(set(attempts))), (2, 1))
        self.assertEqual(self.sql("SELECT state FROM deliveries WHERE agent_id='cache-b'"), "read")
        recovered = self.cli(*self.args, "--once")
        self.assertEqual((recovered["answered"], recovered["recovered"]), (0, 1))
        self.assertEqual(self.cli(*self.args, "--once")["scanned"], 0)
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='delivery_receipt'"), "3")

    def test_overlapping_clients_share_the_same_charges_and_answers(self):
        self.bind()
        self.approve()
        for i in range(3):
            self.ask(f"overlap-{i}")
        clients = [self.start("--once") for _ in range(2)]
        for proc in clients:
            out, err = proc.communicate(timeout=20)
            self.safe((out + err).decode())
            self.assertEqual(proc.returncode, 0)
            self.assertTrue(json.loads(out)["complete"])
        self.assertEqual(self.sql("""
            SELECT count(*),count(DISTINCT reply_to) FROM messages WHERE kind='answer';
            SELECT count(*) FROM mail_attempts;
            SELECT count(*) FROM deliveries WHERE agent_id='cache-b' AND state='done';
            SELECT count(*) FROM action_receipts WHERE operation='delivery_receipt';
        """), "3|3\n3\n3\n9")
        self.assertEqual(self.cli(*self.args, "--once")["scanned"], 0)

    def test_no_implicit_authority_private_policy_local_limit_server_limit_and_stop(self):
        self.bind()
        self.ask("one")
        self.ask("two")
        self.cli(*self.args, "--once", status=3)  # No E08 approval by default.
        self.approve()
        self.cli("online", "--input", self.path, "--once", status=2)
        self.cli("--session", self.sid, "online", "--once", status=2)
        self.cli("--session", self.sid, "online", "--approved", "--once", status=2)  # HTTP lab, not HTTPS
        self.cli(*self.args, "--approved", "--once", status=2)
        self.cli("--confirm-owner", self.login, *self.args, "--once", status=2)
        self.cli(*self.args[:-1], "-", "--once", stdin=json.dumps(POLICY), status=2)
        self.cli(*self.args[:-1], "policy.json", "--once", status=2)
        self.path.chmod(0o644)
        self.cli(*self.args, "--once", status=2)
        self.path.chmod(0o600)
        link = self.lab.root / "linked"
        link.symlink_to(self.path)
        self.cli(*self.args[:-1], link, "--once", status=2)
        rule, = POLICY["rules"]
        for changes in ({"command": "untrusted"}, {"max_replies_per_hour": 0}, {"rules": []},
                        {"rules": [rule, {**rule, "answer": "ambiguous"}]},
                        {"rules": [{**rule, "from_agent_id": "*"}]},
                        {"rules": [{**rule, "answer": "é" * 2049}]},
                        {"rules": [{**rule, "to": "review-c"}]}):
            self.configure(**changes)
            self.cli(*self.args, "--once", status=2)
        for field in ("group_id", "agent_id", "owner_id", "workspace_id", "membership_epoch"):
            self.configure(**{field: 2 if field == "membership_epoch" else "other"})
            self.cli(*self.args, "--once", status=3)
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE state='queued'"), "2")
        self.configure(max_replies_per_hour=1)
        self.sql("UPDATE mail_automation SET hourly_calls=1")
        report = self.cli(*self.args, "--once")
        self.assertEqual((report["answered"], report["throttled"]), (1, 1))
        self.assertEqual(self.cli(*self.args, "--once", status=5)["code"], "limited")
        self.cli("--session", self.sid, "--confirm-owner", self.login, "processing", "stop", "--key", "stop-1")
        self.sql("UPDATE mail_automation SET hourly_calls=6")
        self.cli(*self.args, "--once", status=3)
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE agent_id='cache-b' AND state='queued'"), "1")

    def test_expired_lease_only_reclaimed_if_replay_safe(self):
        self.bind()
        self.approve()
        for safe in (True, False):
            self.sql("UPDATE mail_automation SET replay_safe=" + ("true" if safe else "false"))
            self.ask("safe" if safe else "uncertain")
            row, = self.request(INBOX + "?pending=true", "cache-b")["deliveries"]
            delivery = row["delivery_id"]
            grant = self.cli("--session", self.sid, "processing", "lease", delivery,
                             "--key", f"online.v1.{delivery}.lease.{self.sid}.1")
            self.sql("UPDATE mail_processing SET expires_at=now()-interval '1 second' WHERE outcome='leased'")
            self.cli(*self.args, "--once", status=0 if safe else 6)
            op = uuid.UUID(grant["operation_id"])
            self.assertEqual(self.sql(f"SELECT outcome,lease_epoch FROM mail_processing WHERE operation_id='{op}'"),
                             "answered|2" if safe else "uncertain|1")
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE agent_id='cache-b' AND state='queued'"), "1")
