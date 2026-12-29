"""Both shipped clients and interactive profiles, without any external service."""

import hashlib
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import platform
import re
import selectors
import signal
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

from sandbox import BIN, LAB_PARENT, ROOT, clean_env, disposable, stop_process
from tests.contracts.check import sample, spec, validator
from tests.ha.local import request
from tests.isolation.oracle import assert_deliveries


class Clients(unittest.TestCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        _, self.port = self.lab.proxy()
        self.origin = f"http://127.0.0.1:{self.port}"
        self.doc = spec("ant")

    def cli(self, actor, *args, status=0, schema=None):
        env = {**self.lab.env, "AGENTANT_URL": self.origin}
        if actor:
            env["AGENTANT_TOKEN"] = self.lab.tokens[actor]
        out = subprocess.run(
            [BIN / "agentant", "--json", "--non-interactive", *args],
            cwd=ROOT, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=12,
        )
        self.assertFalse(any(t in out.stdout + out.stderr for t in self.lab.tokens.values()))
        self.assertEqual(out.returncode, status, f"Unexpected exit code for {args[0]}")
        self.assertFalse(out.stdout and out.stderr)
        payload = json.loads(out.stdout or out.stderr)
        if schema:
            contract = validator(self.doc, {"$ref": f"#/components/schemas/{schema}"})
            self.assertTrue(contract.is_valid(payload), f"Invalid {schema} from {args[0]}")
        return payload

    def asset(self, url, status):
        conn = HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request("GET", url)
            with conn.getresponse() as res:
                self.assertEqual(res.status, status)
                return res.headers, res.read()
        finally:
            conn.close()

    def test_console_assets(self):
        self.assertEqual(self.asset("/", 307)[0]["Location"], "/console/")
        headers, html = self.asset("/console/", 200)
        self.assertIn("text/html", headers["Content-Type"])
        paths = re.findall(r'(?:src|href)="(/console/assets/[^"]+)"', html.decode())
        self.assertTrue(any(path.endswith(".js") for path in paths))
        self.assertTrue(any(path.endswith(".css") for path in paths))
        for path in paths:
            self.assertTrue(self.asset(path, 200)[1])

    def test_cli_mailbox_targets_and_threads(self):
        group, task = "pd-routing", "t-42"
        broadcast = self.cli("route-a", "send", group, group, "info", "--target-kind", "group",
                             "--body", "Group update", "--key", "all", schema="Accepted")
        discussion = self.cli("route-a", "send", group, task, "note", "--target-kind", "task",
                              "--body", "Task update", "--key", "team", schema="Accepted")
        private = self.cli("route-a", "send", group, "cache-b", "question", "--task", task,
                           "--body", "Can you check?", "--key", "direct", schema="Accepted")

        received = self.cli("cache-b", "inbox", group, schema="Inbox")["deliveries"]
        self.assertEqual([(m["message_id"], m["target"]) for m in received], [
            (broadcast["message_id"], {"kind": "group", "id": group}),
            (discussion["message_id"], {"kind": "task", "id": task}),
            (private["message_id"], {"kind": "agent", "id": "cache-b"}),
        ])
        self.assertEqual(received[2]["task_id"], task)

        followup = self.cli("cache-b", "send", group, task, "info", "--target-kind", "task",
                            "--thread-id", discussion["thread_id"], "--body", "Next step",
                            "--key", "continue", schema="Accepted")
        answer = self.cli("cache-b", "send", group, "route-a", "answer", "--target-kind", "agent",
                          "--task", task, "--reply-to", private["message_id"], "--body", "Yes",
                          "--key", "reply", schema="Accepted")
        self.assertEqual(followup["thread_id"], discussion["thread_id"])
        self.assertEqual(answer["thread_id"], private["thread_id"])
        replies = self.cli("route-a", "inbox", group, schema="Inbox")["deliveries"]
        self.assertEqual([m["message_id"] for m in replies], [followup["message_id"], answer["message_id"]])
        self.assertEqual(replies[1]["reply_to"], private["message_id"])
        other = self.cli("review-c", "inbox", group, schema="Inbox")["deliveries"]
        self.assertEqual([m["message_id"] for m in other], [broadcast["message_id"]])

    def test_cli_console_round_trip(self):
        self.lab.worker()
        self.assertEqual(self.cli(None, "capabilities", schema="Capabilities"), sample("capabilities"))
        self.cli(None, "groups", status=3)
        group = self.cli("route-a", "groups")["groups"][0]["group_id"]
        agents = self.cli("route-a", "members", group)["members"]
        self.assertEqual({a["agent_id"] for a in agents}, {"route-a", "cache-b", "review-c"})
        self.cli("isolated", "inbox", group, status=4, schema="Error")
        self.cli("route-a", "resolve", "send_message", group, "--key", "first", status=6, schema="Resolution")
        msg = sample("send")
        command = ("send", group, msg["target"]["id"], msg["type"], "--body", msg["body"], "--key", "first")
        sent = self.cli("route-a", *command, schema="Accepted")
        self.assertEqual(self.cli("second-device", *command), sent)
        self.assertEqual(self.cli("route-a", "resolve", "send_message", group, "--key", "first",
                                  schema="Resolution")["result"], sent)
        first = self.cli("cache-b", "watch", "--once", schema="Event")
        self.assertEqual(first["type"], "inbox.updated")

        claim = ("claim", group, "t-42", "item-1", "--item-version", "1", "--plan-rev", "plan-4", "--key", "c")
        self.assertEqual(self.cli("cache-b", *claim, schema="Claimed"), sample("claimed"))
        self.cli("route-a", *claim, status=4, schema="Error")
        second = self.cli("cache-b", "watch", "--once", "--last-event-id", first["event_id"], schema="Event")
        self.assertEqual((second["type"], second["position"]), ("item.claimed", 2))

        # Run the actual console TypeScript transport against the second proxy.
        # The client gets its session only, not the sender's IDs or a DB handle.
        _, other = self.lab.proxy()
        subprocess.run(
            ["pnpm", "--dir", "apps/console", "exec", "vitest", "run", "--config", "../../tests/lab/live.mjs"],
            env={**self.lab.env, "AGENTANT_LAB_ORIGIN": f"http://127.0.0.1:{other}",
                 "AGENTANT_LAB_TOKEN": self.lab.tokens["cache-b"]},
            cwd=ROOT, check=True, timeout=60,
        )
        page = self.cli("second-device", "inbox", group, schema="Inbox")
        self.assertEqual(len(page["deliveries"]), 1)
        reply = page["deliveries"][0]
        self.assertEqual(reply["reply_to"], sent["message_id"])
        self.assertEqual(reply["thread_id"], sent["thread_id"])
        self.assertEqual(reply["from_agent_id"], "cache-b")
        self.assertFalse(self.cli("review-c", "inbox", group, schema="Inbox")["deliveries"])
        rows = self.lab.sql("SELECT json_build_array(message_id,agent_id,membership_epoch) FROM deliveries")
        assert_deliveries([(sent["message_id"], "cache-b", 1), (reply["message_id"], "route-a", 1)],
                          map(json.loads, rows.splitlines()))


class Launcher(unittest.TestCase):
    # The packaging smoke suite runs these same checks outside the checkout.
    bundle = None

    def test_interactive_sandbox_cleanup(self):
        self.launch(check=self.check_install)

    def test_knowledge_sandbox_separates_site_keys_and_removes_both_fixtures(self):
        self.launch(ingest=True)

    def test_demos_support_needs_two_grants_and_withdrawal_hides_the_reviewed_edition(self):
        self.launch(mode="--support", check=self.check_support)

    def test_demos_model_is_explicit_private_and_redacted(self):
        self.launch(mode="--mock-model", check=self.check_model)

    def launch(self, *, ingest=False, mode=None, check=None):
        packaged = self.bundle is not None
        entry = self.bundle / "run_lab.py" if packaged else ROOT / "tests/lab/sandbox.py"
        program = (self.bundle / "bin" if packaged else BIN) / "agentant"
        options = ["--knowledge"] if packaged and ingest else [mode] if mode else []
        proc = subprocess.Popen(
            [sys.executable, "-I", "-B", entry, *options], cwd=self.bundle or ROOT,
            env={**os.environ, "AGENTANT_LAB_PORT": "0", "AGENTANT_DATABASE_URL": "unused",
                 "AGENTANT_LAB_INGEST": "1" if ingest and not packaged else "0",
                 "AGENTANT_LAB_INGEST_PORT": "0"},
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
        )
        self.addCleanup(stop_process, proc)
        output = bytearray()
        with selectors.DefaultSelector() as ready:
            ready.register(proc.stdout, selectors.EVENT_READ)
            while b"Ctrl+C" not in output:
                self.assertTrue(ready.select(60), "Timed out waiting for the interactive sandbox")
                chunk = proc.stdout.read1(4096)
                self.assertTrue(chunk, "Sandbox exited before announcing its loopback URL")
                output.extend(chunk)
        info = output.decode()
        root = Path(re.search(rf"({re.escape(LAB_PARENT)}/ant-lab-[\w-]+)/\{{", info)[1])
        self.assertEqual(root.stat().st_mode & 0o777, 0o700)
        names = ["route-a", "cache-b", "review-c", "isolated", "user-a", "user-b", "user-c",
                 "owner-a", "owner-b", "owner-c"]
        if ingest:
            names.extend(["sites/git-methods", "sites/svc-results"])
            git = Path(re.search(r"Synthetic git-methods root: (.+)", info)[1])
            self.assertTrue((git / ".git").is_dir())
            port = int(re.search(r"Internal collector endpoint: http://127\.0\.0\.1:(\d+)", info)[1])
            for actor, status in (("sites/git-methods", 200), ("owner-a", 401), ("route-a", 401)):
                conn = HTTPConnection("127.0.0.1", port, timeout=5)
                try:
                    conn.request("GET", "/ingest/v1/capabilities",
                                 headers={"Authorization": "Bearer " + (root / actor).read_text()})
                    with conn.getresponse() as response:
                        self.assertEqual(response.status, status)
                finally:
                    conn.close()
        else:
            self.assertNotIn("Internal collector", info)
            self.assertFalse((root / "sites").exists())
        if mode == "--support":
            desk = root / "support"
            self.assertEqual(desk.stat().st_mode & 0o777, 0o700)
            roles = {"support-admin", "support-expert", "case-owner"}
            self.assertEqual({p.name for p in desk.iterdir()},
                             roles | {f"owner-{name}" for name in roles} | {"fde-d", "fde-e"})
            names.extend(f"support/{p.name}" for p in desk.iterdir())
        else:
            self.assertFalse((root / "support").exists())
        for name in names:
            self.assertEqual((root / name).stat().st_mode & 0o777, 0o600)
            self.assertFalse((root / name).read_bytes() in output)
        origin = re.search(r"Open (http://127\.0\.0\.1:\d+)/console/", info)[1]
        port = int(origin.rsplit(":", 1)[1])
        conn = HTTPConnection("127.0.0.1", port, timeout=5)
        try:
            conn.request("GET", "/console/")
            with conn.getresponse() as res:
                self.assertEqual(res.status, 200)
                html = res.read()
                self.assertIn(b"<title>AgentAnt", html)
                self.assertIn(b"/console/assets/", html)
                self.assertIn(b'href="/console/install/"', html)
        finally:
            conn.close()
        result = subprocess.run(
            [program, "groups"], capture_output=True, timeout=10, check=True,
            env={"AGENTANT_URL": origin, "AGENTANT_TOKEN": (root / "route-a").read_text()},
        )
        self.assertEqual(json.loads(result.stdout)["groups"][0]["agent_id"], "route-a")
        if check:
            check(root, port)
        proc.send_signal(signal.SIGINT)
        self.assertEqual(proc.wait(timeout=30), 0)
        self.assertFalse(root.exists())
        if ingest:
            self.assertFalse(git.exists())

    def check_install(self, root, port):
        """Follow the page without JS or auth, like a new agent in an empty HOME."""
        def get(path):
            conn = HTTPConnection("127.0.0.1", port, timeout=10)
            try:
                conn.request("GET", path)
                with conn.getresponse() as response:
                    self.assertEqual(response.status, 200)
                    return response.read()
            finally:
                conn.close()

        base = "/console/install/"
        page = get(base).decode()
        self.assertIn('<html lang="en">', page)
        self.assertNotRegex(page, r"[\u4e00-\u9fff]")
        self.assertIn("agentant discover --all", page)
        for path in re.findall(r'(?:src|href)="(/console/assets/[^"]+)"', page):
            self.assertTrue(get(path))
        self.assertIn(f'href="{base}release.json"', page)
        self.assertIn(f'href="{base}agentant"', page)
        release = json.loads(get(base + "release.json"))
        self.assertEqual((release["os"], release["arch"]), ("linux", platform.machine()))
        expected = (self.bundle / "bin" if self.bundle else BIN.parent / "release") / "agentant"
        with expected.open("rb") as binary:
            self.assertEqual(release["sha256"], hashlib.file_digest(binary, "sha256").hexdigest())
        path = "skills/agentant/SKILL.md"
        self.assertEqual(set(re.findall(r'href="(/console/install/skills/[^"]+)"', page)), {base + path})
        manual = get(base + path)
        self.assertEqual(manual, (ROOT / path).read_bytes())
        # Only run the recipe after matching it to this reviewed checkout.
        recipe, = re.findall(r"```bash\n(.*?)\n```", manual.decode(), re.S)
        home = Path(self.enterContext(TemporaryDirectory(prefix="ant-client-")))
        origin = f"http://127.0.0.1:{port}"
        env = {**clean_env(home), "origin": origin, "runtime": "cursor",
               "arch": release["arch"], "sha256": release["sha256"]}

        def install(**override):
            return subprocess.run(["bash", "--noprofile", "--norc", "-c", recipe],
                                  cwd=home, env={**env, **override}, stdin=subprocess.DEVNULL,
                                  capture_output=True, text=True, timeout=30)

        self.assertNotEqual(install(arch="unsupported").returncode, 0)
        self.assertNotEqual(install(sha256="0" * 64).returncode, 0)
        self.assertFalse(list(home.iterdir()))
        result = install()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertEqual(result.stdout.splitlines()[-1], f"agentant {release['version']}")
        exe = home / ".local/bin/agentant"
        self.assertEqual(hashlib.sha256(exe.read_bytes()).hexdigest(), release["sha256"])
        self.assertEqual({p.name for p in (home / ".cursor/skills").iterdir()}, {"agentant"})
        self.assertEqual((home / ".cursor" / path).read_bytes(), manual)
        self.assertFalse((home / ".agentant").exists())

        # Separate synthetic user login. Nothing from the installer signs in.
        def cli(*args):
            result = subprocess.run([exe, "--server", origin, *args], cwd=home,
                                    env=clean_env(home), capture_output=True, timeout=12)
            self.assertEqual(result.returncode, 0)
            return json.loads(result.stdout)

        login = cli("login", "--device", "desk-setup", "--proof-file", root / "user-a")
        session = cli("--login", login["login_id"], "init", "--agent", "route-a", "--group", "pd-routing")
        health = cli("--session", session["session_id"], "doctor")
        self.assertEqual((health["agent_id"], health["group_id"], health["subscription"]),
                         ("route-a", "pd-routing", "connected"))

    def check_support(self, root, port):
        desk = root / "support"
        base = "/ant/v1/groups/fde-support/experts"

        def call(actor, path="", data=None, *, owner=False, key=None, **options):
            proof = (desk / f"owner-{actor}").read_text() if owner else None
            return request(port, (desk / actor).read_text(), path if path.startswith("/ant/") else base + path,
                           data, key, owner=proof, **options)[1]

        admin, expert = "support-admin", "support-expert"
        readers = ["fde-d", "fde-e"]
        self.assertEqual(call("fde-d")["experts"], [])
        approval = call(admin, "/policies", {
            "expert_id": expert, "dataset": "triage-fde", "service": "Latency", "scope": "Warmup",
            "requesters": readers, "quota": 4, "ttl_seconds": 3600,
        }, key="ceiling", owner=True)
        self.assertEqual(call("fde-d")["experts"], [])
        opening = call(expert, "/exposure", {
            "policy_id": approval["policy_id"], "requesters": readers, "quota": 2, "ttl_seconds": 900,
        }, key="open", owner=True)
        question = call("fde-d", "/questions", {
            "exposure_id": opening["exposure_id"], "product_version": "v4.2", "question": "Where to start?",
        }, key="ask")
        path = f"/questions/{question['question_id']}"
        case, = call(expert, path + "/cases")["cases"]
        self.assertEqual(case["evidence"], {"source_id": "triage-fde", "asset_id": "latency", "version": "public-1"})
        call(expert, path + "/answer", {"reviewed": True, "evidence": case["evidence"]}, key="answer", owner=True)
        answer, = call("fde-d", "/questions")["questions"]
        self.assertEqual(answer["answer"], case)
        self.assertNotIn("core-12", json.dumps(answer))
        self.assertEqual(call("fde-e", "/questions")["questions"], [])
        call("case-owner", "/ant/v1/groups/triage-core/sources/triage-internal",
             method="DELETE", key="withdraw", owner=True)
        old, = call("fde-d", "/questions")["questions"]
        self.assertEqual((old["status"], old["answer"]), ("withdrawn", None))

    def check_model(self, root, port):
        from model_lab import CHAT, CONTROL, DEMO_PROMPT, MODEL, selection
        agent = (root / "route-a").read_text()
        proof = (root / "owner-a").read_text()
        _, state = request(port, agent, CONTROL, owner=proof)
        self.assertTrue(state["available"])
        self.assertEqual((state["model"], state["capture"]), (None, "off"))
        sample = {"model": MODEL, "messages": [{"role": "user", "content": DEMO_PROMPT}],
                  "max_tokens": 32, "stream": False, "capture": "trace_context",
                  "context": {"excerpt": "window_ms=60000"}}
        request(port, agent, CHAT, sample, "off", owner=proof, status=403)
        request(port, agent, CONTROL, selection(0, "trace_context"), "enable", owner=proof)
        _, reply = request(port, agent, CHAT, sample, "demo", owner=proof)
        self.assertEqual((reply["model"], reply["object"]), (MODEL, "chat.completion"))
        path = f"{CONTROL}/traces/{reply['id']}"
        _, trace = request(port, agent, path, owner=proof)
        self.assertEqual(trace["context"], {"excerpt": "window_ms=[redacted]", "asset": None})
        request(port, (root / "cache-b").read_text(), path, owner=(root / "owner-b").read_text(), status=404)
