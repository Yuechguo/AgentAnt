"""Native Rust runtime, synthetic private homes, and the transactional lab queue."""
from contextlib import closing
import hashlib
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import subprocess
import threading
import uuid

from sandbox import BIN, ROOT
from test_service import INBOX, LabCase
from test_workflows import A, B, C, REGISTRY, RUNS, RUNTIME, result, service, spec


class RuntimeCli(LabCase):
    def setUp(self):
        super().setUp()
        self.env = {**self.lab.env, "AGENTANT_URL": f"http://127.0.0.1:{self.port}"}
        self.lab.export_fixture("user-b")
        login = self.cli("login", "--device", "runtime", "--proof-file", self.lab.root / "user-b")
        self.login = login["login_id"]
        session = self.cli("init", "--login", self.login, "--group", "pd-routing", "--agent", B)
        self.session = session["session_id"]
        self.policy = self.lab.root / "policy.json"
        self.policy.touch(mode=0o600)

    def cli(self, *args, status=0, env=None, body=None):
        if body is not None:
            args = (*args, "--input", "-")
        proc = subprocess.run([BIN / "agentant", *args], cwd=ROOT, env=env or self.env,
                              input=json.dumps(body) if body is not None else "",
                              capture_output=True, text=True, timeout=15)
        text = proc.stdout + proc.stderr
        secrets = set(self.lab.tokens.values())
        for path in (Path((env or self.env)["HOME"]) / ".agentant").glob("*.json"):
            for profile in json.loads(path.read_text())["profiles"]:
                secrets.add(profile["login"]["token"])
                secrets.update(s["token"] for s in profile["sessions"])
        # Never print the contents of a failed command or any credential.
        self.assertFalse(any(t in text for t in secrets | {"aart_", "handler-private-marker"}))
        self.assertEqual(proc.returncode, status, f"unexpected exit for {args[0]}")
        self.assertFalse(proc.stdout and proc.stderr)
        return json.loads(text)

    def runtime(self, *args, owner=False, **kwargs):
        confirm = ["--confirm-owner", self.login] if owner else []
        return self.cli("--session", self.session, "--group", "pd-routing", *confirm,
                        "runtime", *args, **kwargs)

    def start(self, mode, count):
        offer = self.request(REGISTRY, B, service(mode=mode), "offer", owner=self.lab.owner("b"))
        self.sid = offer["service_id"]
        self.request(f"{RUNTIME}/{self.sid}/heartbeat", B, {"accepting": True, "load": 0}, "alive")
        run = self.request(RUNS, A, spec(count, allow_partial=True), "run")
        self.run_path = f"{RUNS}/{run['run_id']}"
        self.serve = ("serve", self.sid, "--input", self.policy, "--once")

    def configure(self, **options):
        config = {"mode": "autonomous", "max_calls": 20, "concurrency": 2,
                  "handler": {"kind": "answers", "answers": {
                      "W01": {"output": {"answer": "yes"}},
                      "W02": {"decline": "no data"},
                      "W03": {"output": {"answer": "other"}},
                  }}, **options}
        self.policy.write_text(json.dumps(config), encoding="utf-8")

    def test_two_private_profiles_from_publication_to_owner_review(self):
        self.lab.export_fixture("user-a")
        home = self.lab.root / "requester"
        home.mkdir(mode=0o700)
        requester = {**self.env, "HOME": str(home)}

        def a(*args, **options):
            return self.cli(*args, env=requester, **options)

        login = a("login", "--device", "desk", "--proof-file", self.lab.root / "user-a")["login_id"]
        a("session", "issue", "pd-routing", "--agent", A, "--key", "use-a")
        self.assertEqual(a("whoami")["agent_id"], A)
        self.assertEqual(self.cli("whoami")["agent_id"], B)
        sid = self.cli("--confirm-owner", self.login, "registry", "publish", "--key", "offer",
                       body=service(role="sre", discoverers=[A]))["service_id"]
        self.cli("registry", "heartbeat", sid, "--key", "online", body={"accepting": True, "load": 0})
        visible, = a("registry", "list", "--role", "sre", "--capability", "sre.check")["services"]
        self.assertEqual(visible["service_id"], sid)
        self.assertEqual(a("registry", "show", sid)["input_schema"], {"field": "string"})
        run = a("workflow", "start", "--key", "check-1", body=spec())["run_id"]
        self.configure()
        self.assertEqual(self.runtime("serve", sid, "--once", "--input", self.policy)["results"], 1)
        ready = a("workflow", "show", run)
        self.assertEqual(ready["status"], "ready")
        self.assertEqual(a("workflow", "events", run, "--after", "0")["next"], ready["revision"])
        draft = {"revision": ready["revision"], "recipients": [C], "body": "Synthetic health: yes"}
        a("workflow", "draft", run, "--key", "stage-1", body=draft)
        self.assertFalse(self.request(INBOX, C)["deliveries"])
        review = a("workflow", "show", run)["draft"]
        self.assertEqual((review["body"], review["recipients"]), (draft["body"], [C]))
        confirmed = {key: review[key] for key in ("revision", "digest")}
        a("workflow", "approve", run, "--key", "sign-1", body=confirmed, status=3)
        publish = ("--confirm-owner", login, "workflow", "approve", run, "--key", "sign-1")
        signed = a(*publish, body=confirmed)
        self.assertEqual(a(*publish, body=confirmed), signed)
        single, = self.request(INBOX, C)["deliveries"]
        self.assertEqual(signed["message_ids"], [single["message_id"]])
        self.cli("--confirm-owner", self.login, "registry", "withdraw", sid, "--key", "retire")
        self.assertFalse(a("registry", "list")["services"])

    def test_once_drains_only_approved_steps_within_budget_and_skips_uncertain(self):
        self.start("autonomous", 4)
        self.configure(max_calls=1)
        self.policy.chmod(0o644)
        self.runtime(*self.serve, status=2)
        self.policy.chmod(0o600)
        self.assertEqual(self.runtime(*self.serve)["calls"], 1)
        self.configure()
        report = self.runtime(*self.serve)
        self.assertEqual((report["calls"], report["unhandled"]), (2, 1))
        self.assertFalse(any(s in json.dumps(report) for s in ("metric-", "no data", "yes", "route-a")))
        steps = self.request(self.run_path)["steps"]
        self.assertEqual([s["status"] for s in steps], ["result", "declined", "result", "pending"])
        self.assertEqual([s["attempts"] for s in steps], [1, 1, 1, 0])
        action = ("act", self.sid, steps[3]["request_id"])
        self.runtime(*action, "--key", "claim", body={"action": "accept"})
        self.runtime(*action, "--key", "stop", body={"action": "uncertain", "lease_epoch": 1}, status=6)
        self.configure(handler={"kind": "answers", "answers": {"W04": {"output": {"answer": "no"}}}})
        report = self.runtime(*self.serve)
        self.assertEqual((report["calls"], report["uncertain"]), (0, 1))
        self.runtime(*action, "--key", "take", body={"action": "takeover"}, status=3)
        taken = self.runtime(*action, "--key", "take", body={"action": "takeover"}, owner=True)
        self.assertEqual(taken["lease_epoch"], 2)
        self.runtime(*action, "--key", "stale", body=result(1), status=4)

    def test_limited_and_lost_runtime_replies_replay_only_the_same_operation(self):
        self.start("autonomous", 1)
        counter = self.lab.root / "calls"
        image = self.lab.root / "handler"
        image.write_text(f"""#!/usr/bin/python3
import json, sys
assert json.load(sys.stdin) == {{"field": "metric-0"}}
with open({str(counter)!r}, "a") as calls:
    calls.write("1")
print(json.dumps({{"output": {{"answer": "done"}}}}))
""")
        image.chmod(0o500)
        self.configure(service_id=self.sid, handler={
            "kind": "exec", "steps": ["W01"], "executable": str(image),
            "timeout_ms": 2000, "sha256": hashlib.sha256(image.read_bytes()).hexdigest(),
        })
        backend = self.port
        attempts = {"accept": [], "show": [], "result": []}

        class Faults(BaseHTTPRequestHandler):
            def log_message(self, *_):
                pass

            def forward(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                op = None
                if "/requests/" in self.path:
                    op = json.loads(body)["action"] if body else "show"
                    attempts[op].append((self.path, self.headers.get("Idempotency-Key"),
                                         hashlib.sha256(body).digest()))
                    if op == "show" and len(attempts[op]) == 1:
                        self.send_response(429)
                        self.send_header("Retry-After", "1")
                        self.end_headers()
                        return
                headers = {k: self.headers[k] for k in ("Authorization", "Content-Type", "Idempotency-Key")
                           if k in self.headers}
                with closing(HTTPConnection("127.0.0.1", backend, timeout=10)) as conn:
                    conn.request(self.command, self.path, body or None, headers)
                    with conn.getresponse() as response:
                        data = response.read()
                        if op in ("accept", "result") and len(attempts[op]) == 1 and response.status == 200:
                            return  # Close only after the real Proxy committed the write.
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
        env = {**self.env, "AGENTANT_URL": f"http://127.0.0.1:{edge.server_port}",
               "AGENTANT_TOKEN": self.lab.tokens[B]}
        report = self.cli("runtime", *self.serve, env=env)
        self.assertEqual((report["calls"], report["results"]), (1, 1))
        for calls in attempts.values():
            self.assertEqual((len(calls), len(set(calls))), (2, 1))
        self.assertNotEqual(attempts["accept"][0][1], attempts["result"][0][1])
        self.assertEqual(counter.read_text(), "1")
        self.assertEqual(self.sql("SELECT attempts FROM workflow_steps"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")

    def test_interactive_is_notification_only_until_owner_and_correction_uses_result_id(self):
        self.start("interactive", 1)
        self.policy.write_text('{"mode":"interactive"}')
        before = self.sql("SELECT count(*) FROM action_receipts")
        notice = self.runtime(*self.serve)
        self.assertEqual((notice["calls"], notice["pending"]), (0, 1))
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts"), before)
        self.configure()
        self.runtime(*self.serve, status=2)  # Server mode never falls back to autonomous.
        row, = self.runtime("queue", self.sid)["requests"]
        self.assertNotIn("input", row)
        request = row["request_id"]
        details = self.runtime("show", self.sid, request)
        self.assertEqual(details["input"], {"field": "metric-0"})
        act = ("act", self.sid, request)
        self.runtime(*act, "--key", "accept", body={"action": "accept"}, status=3)
        self.runtime(*act, "--key", "accept", body={"action": "accept"}, owner=True)
        self.runtime(*act, "--key", "progress", body={"action": "progress", "lease_epoch": 1, "percent": 42})
        old = self.runtime(*act, "--key", "respond", body=result(1))
        correction = {"action": "correction", "previous_id": old["result_id"], "output": {"answer": "updated"}}
        self.runtime(*act, "--key", "correct", body=correction, status=3)
        self.runtime(*act, "--key", "wrong-id", owner=True,
                     body={**correction, "previous_id": details["message_id"]}, status=4)
        new = self.runtime(*act, "--key", "correct", body=correction, owner=True)
        self.assertNotEqual(new["result_id"], old["result_id"])
        self.assertEqual(self.runtime("show", self.sid, request)["result_id"], new["result_id"])

    def test_private_grant_replay_scope_budget_and_revocation_without_a_login(self):
        self.start("delegated", 2)
        self.configure(mode="delegated")
        empty = self.lab.root / "delegate-home"
        empty.mkdir(mode=0o700)
        env = {**self.env, "HOME": str(empty)}
        path = empty / "grant"
        mint = ("grant", self.sid, "--ttl-seconds", "120", "--max-calls", "1", "--key", "mint", "--grant-file")
        self.runtime(*mint, path, status=3)
        self.assertFalse(path.exists())
        issued = self.runtime(*mint, path, owner=True)
        self.assertTrue(issued["saved"])
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(path.stat().st_nlink, 1)
        self.runtime(*mint, path, owner=True, status=2)
        replay = self.runtime(*mint, empty / "replay", owner=True)
        self.assertEqual(replay, {**issued, "saved": False})
        self.assertFalse((empty / "replay").exists())
        args = (*self.serve, "--grant-file", path)
        self.runtime(*args, status=2)  # Never combine an Agent session with this grant.
        self.cli("runtime", *args, env={**env, "AGENTANT_URL": "http://127.0.0.1:1"}, status=3)
        self.cli("runtime", "serve", str(uuid.uuid4()), *args[2:], env=env, status=3)
        path.chmod(0o644)
        self.cli("runtime", *args, env=env, status=2)
        path.chmod(0o600)
        self.assertEqual(self.cli("runtime", *args, env=env)["calls"], 1)
        grant, = self.runtime("grants", owner=True)["grants"]
        self.assertEqual((grant["grant_id"], grant["used_calls"]), (issued["grant_id"], 1))
        self.runtime("revoke", grant["grant_id"], "--key", "revoke", owner=True)
        self.cli("runtime", *args, env=env, status=3)
        self.assertFalse((empty / ".agentant").exists())
        self.assertEqual(self.sql("SELECT sum(attempts) FROM workflow_steps"), "1")

    def test_pinned_executable_gets_only_input_and_timeout_is_not_replayed(self):
        self.start("autonomous", 2)
        image = self.lab.root / "approved"
        image.write_text("""#!/usr/bin/python3
import json, os, sys, time
assert len(sys.argv) == 1 and 'HOME' not in os.environ and 'AGENTANT_URL' not in os.environ
print('handler-private-marker', file=sys.stderr)
data = json.load(sys.stdin)
assert list(data) == ['field']
if data['field'] == 'metric-1':
    time.sleep(5)
print(json.dumps({'output': {'answer': 'only-input'}}))
""")
        image.chmod(0o500)
        handler = {"kind": "exec", "steps": ["W01"], "executable": str(image),
                   "timeout_ms": 2000, "sha256": hashlib.sha256(image.read_bytes()).hexdigest()}
        self.configure(service_id=self.sid, handler={**handler, "sha256": "0" * 64})
        self.runtime(*self.serve, status=2)
        self.assertEqual(self.sql("SELECT sum(attempts) FROM workflow_steps"), "0")
        self.configure(service_id=self.sid, handler=handler)
        self.assertEqual(self.runtime(*self.serve)["results"], 1)
        self.configure(service_id=self.sid, handler={**handler, "steps": ["W02"], "timeout_ms": 250})
        self.assertEqual(self.runtime(*self.serve, status=6)["code"], "outcome_unknown")
        self.assertEqual(self.runtime(*self.serve)["calls"], 0)
        steps = self.request(self.run_path)["steps"]
        self.assertEqual(steps[0]["output"], {"answer": "only-input"})
        self.assertEqual((steps[1]["status"], steps[1]["attempts"]), ("uncertain", 1))
