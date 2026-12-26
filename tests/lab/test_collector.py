"""Synthetic sources only. Inspect both sides of the collector's HTTP boundary."""

import base64
from collections import deque
from hashlib import sha256
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
from pathlib import Path
import re
import secrets
import shutil
import subprocess
import tempfile
import threading
import unittest

from sandbox import BIN, ROOT, clean_env
from test_service import LabCase
from tests.contracts.check import component, spec
from tests.isolation.git_methods import TRIAGE_FILE, git_methods, triage
from tests.isolation.oracle import FIXTURES, Run, SCENARIO


def manifest_hash(revision, items):
    core = {"source_revision": revision, "selected": items}
    return sha256(json.dumps(core, sort_keys=True, separators=(",", ":")).encode()).hexdigest()


class Receiver:
    """One scripted loopback listener. Never retain authorization or key headers."""

    def __init__(self, case, token):
        self.expected = deque()
        self.calls = []
        self.keys = set()
        self.valid = True
        peer = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def exchange(self):
                raw = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                peer.valid &= self.headers.get_all("Authorization") == ["Bearer " + token]
                peer.valid &= self.command == "POST" or not raw
                if self.command == "POST":
                    key = self.headers.get("Idempotency-Key", "")
                    fingerprint = sha256(key.encode()).digest()
                    peer.valid &= bool(re.fullmatch(r"[a-zA-Z0-9._:-]{1,128}", key))
                    peer.valid &= fingerprint not in peer.keys
                    peer.keys.add(fingerprint)
                    peer.valid &= bool(raw) != self.path.endswith("/claim")
                peer.calls.append(json.loads(raw) if raw else None)
                if not peer.expected:
                    peer.valid = False
                    self.send_response(400)
                    self.end_headers()
                    return
                method, path, status, reply, headers = peer.expected.popleft()
                peer.valid &= self.command == method and self.path == "/ingest/v1/" + path
                body = json.dumps(reply).encode() if reply is not None else b""
                self.send_response(status)
                if body:
                    self.send_header("Content-Type", "application/json")
                for name, value in headers.items():
                    self.send_header(name, value)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            do_GET = do_POST = exchange

        server = HTTPServer(("127.0.0.1", 0), Handler)
        self.url = f"http://127.0.0.1:{server.server_port}"
        thread = threading.Thread(target=server.serve_forever, args=(0.02,))
        thread.start()
        case.addCleanup(server.server_close)
        case.addCleanup(thread.join)
        case.addCleanup(server.shutdown)

    def expect(self, method, path, status, reply=None, **headers):
        self.expected.append((method, path, status, reply, headers))

    def claim(self, source, queue, **fields):
        self.expect("GET", "capabilities", 200, {
            "api_version": "1", "max_batch_bytes": 262144, "max_items": 128,
            "site_id": "fixture-site", "source_id": source,
        })
        self.expect("POST", queue + "/claim", 200, {
            "lease_epoch": 3, "expires_at": "2030-01-01T00:00:00Z", "site_id": "fixture-site",
            "group_id": "pd-routing", "source_id": source, "binding_id": "fixture-binding",
            "mode": "summary" if source == "svc-results" else "snapshot", **fields,
        })


def invoke(command, source, root, *args, env):
    return subprocess.run(
        [BIN / "ant-collector", command, "--source", source, "--root", root, *args],
        cwd=ROOT, env=env, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=15,
    )


def git(repo, *args):
    return subprocess.check_output(
        ["git", "-c", "core.hooksPath=/dev/null", "-c", "user.name=Fixture",
         "-c", "user.email=fixture@example.invalid", *args],
        cwd=repo, env={**clean_env(repo), "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"},
        stdin=subprocess.DEVNULL,
    )


class Collector(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.manifest_contract = component(spec("ingest"), "Manifest")

    def setUp(self):
        self.work = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.token = secrets.token_urlsafe(32)
        self.wire = Receiver(self, self.token)
        self.env = {
            **clean_env(self.work), "ANTCOLONY_INGEST_URL": self.wire.url,
            "ANTCOLONY_SITE_TOKEN": self.token, "ANTCOLONY_TOKEN": secrets.token_urlsafe(32),
            "GIT_DIR": str(self.work / "unrelated"), "GIT_WORK_TREE": str(self.work),
        }
        self.run_markers = Run()

    def cli(self, command, source, root, *args, error=None):
        out = invoke(command, source, root, *args, env=self.env)
        self.assertTrue(self.wire.valid and not self.wire.expected, "Unexpected HTTP exchange")
        self.assertFalse(any(text in out.stdout + out.stderr for text in
                             (str(root), self.token, self.env["ANTCOLONY_TOKEN"])))
        self.run_markers.check("cache-b", "log", [out.stdout, out.stderr, self.wire.calls])
        self.assertEqual(out.returncode, int(error is not None), command)
        self.assertFalse(out.stdout and out.stderr)
        value = json.loads(out.stderr or out.stdout)
        if error:
            self.assertEqual(value, {"error": error})
        return value

    def preview(self, source, root, *args):
        self.wire.claim(source, "previews", preview_id="p")
        self.wire.expect("POST", "previews/p/manifest", 204)
        result = self.cli("preview", source, root, *args)
        body = self.wire.calls[-1]
        self.assertTrue(self.manifest_contract.is_valid(body))
        self.assertEqual(set(body), {"lease_epoch", "source_revision", "manifest_digest", "selected"})
        self.assertEqual(body.pop("lease_epoch"), 3)
        items = body["selected"]
        self.assertEqual([s["asset_id"] for s in items], sorted({s["asset_id"] for s in items}))
        for item in items:
            self.assertEqual(set(item), {"asset_id", "digest", "kind", "size_bytes", "locator"})
        self.assertEqual(body["manifest_digest"], manifest_hash(body["source_revision"], items))
        self.assertEqual(result["manifest_digest"], body["manifest_digest"])
        return body

    def test_local_reference_trusted_change_periodic_diff_delete_and_rollback(self):
        repo, history = self.enterContext(git_methods())
        initial, revised, deleted = (x["commit"] for x in history.values())
        git(repo, "update-ref", "refs/heads/main", initial)
        (repo / "armory/pd/negative.md").write_text(self.run_markers.sample("raw_report"))
        scan = self.cli("scan", "git-methods", repo)
        self.assertEqual(scan["source_revision"], initial)
        self.assertEqual([i["kind"] for i in scan["selected"]], ["method", "counterexample", "skill"])
        self.assertNotIn("Rule:", json.dumps(scan))
        self.assertFalse((repo / history["initial"]["path"]).exists())  # no checkout
        query = self.cli("query", "git-methods", repo, "--select", "method", "--text", "Rule:")
        self.assertTrue(query["hits"][0]["snippet"].startswith(history["initial"]["snippet"]))
        git(repo, "update-ref", "refs/heads/main", revised)
        rename = self.cli("changes", "git-methods", repo, "--since", initial, "--event", revised)
        self.assertEqual(rename, self.cli("changes", "git-methods", repo, "--since", initial))
        self.assertEqual(len(rename["changes"]), 1)
        self.assertEqual(rename["changes"][0]["change"], "rename")
        self.assertEqual(rename["changes"][0]["from"], history["initial"]["path"])
        self.assertEqual(rename["changes"][0]["item"]["locator"], history["revised"]["path"])
        self.cli("changes", "git-methods", repo, "--since", initial, "--event", initial,
                 error="revision_changed")
        self.assertFalse(self.cli("changes", "git-methods", repo, "--since", revised)["changes"])
        git(repo, "update-ref", "refs/heads/main", deleted)
        delta = self.cli("changes", "git-methods", repo, "--since", revised)
        self.assertEqual(delta["changes"], [{"asset_id": "method", "change": "delete"}])
        git(repo, "update-ref", "refs/heads/main", initial)
        delta = self.cli("changes", "git-methods", repo, "--since", deleted)
        self.assertEqual(delta["changes"][0]["change"], "add")
        self.assertFalse(self.wire.calls)

    def test_commit_bytes_and_only_explicitly_selected_metadata(self):
        repo, history = self.enterContext(git_methods())
        revision = history["revised"]["commit"]
        git(repo, "update-ref", "refs/heads/main", revision)
        selected = ("--select", "skill", "--select", "method")
        m = self.preview("git-methods", repo, *selected)
        self.assertEqual(m["source_revision"], revision)
        self.assertEqual([s["asset_id"] for s in m["selected"]], ["method", "skill"])
        self.wire.claim("git-methods", "runs", run_id="r", policy_rev=2, received=[], **m)
        for n, item in enumerate(m["selected"]):
            self.wire.expect("POST", "runs/r/batches", 200, {"batch_no": n, "digest": item["digest"]})
        self.wire.expect("POST", "runs/r/complete", 202)
        result = self.cli("upload", "git-methods", repo, *selected)
        self.assertEqual(result["state"], "staged")
        for n, item in enumerate(m["selected"]):
            data = git(repo, "cat-file", "blob", revision + ":" + item["locator"])
            digest = sha256(data).hexdigest()
            self.assertEqual((item["size_bytes"], item["digest"]), (len(data), digest))
            self.assertTrue(self.wire.calls[-3 + n] == {
                "batch_no": n, "lease_epoch": 3, "digest": digest,
                "content": base64.b64encode(data).decode(),
            })
        self.assertEqual(self.wire.calls[-1], {
            "lease_epoch": 3, "manifest_digest": m["manifest_digest"], "batch_count": 2,
        })

    def test_triage_grant_does_not_overlap_the_methods_glob(self):
        repo, revision = self.enterContext(triage())
        internal = self.cli("scan", "triage-internal", repo)
        case, = internal["selected"]
        self.assertEqual((case["asset_id"], case["locator"]), ("core-12", TRIAGE_FILE))
        self.assertEqual(internal["source_revision"], revision)
        self.assertEqual((internal["group_id"], internal["audience_limit"]), ("triage-core", ["case-owner"]))
        ordinary = self.cli("scan", "git-methods", repo)
        self.assertEqual([i["asset_id"] for i in ordinary["selected"]], ["method"])
        self.cli("query", "git-methods", repo, "--select", "method.core-12", "--text", "Internal",
                 error="invalid_input")
        self.cli("query", "triage-internal", repo, "--select", "method", "--text", "unrelated",
                 error="invalid_input")
        self.wire.claim("triage-internal", "previews", preview_id="p", group_id="fde-support")
        self.cli("preview", "triage-internal", repo, error="site_scope_mismatch")

    def test_summary_projection_before_hashing_and_noncontiguous_resume(self):
        root = shutil.copytree(FIXTURES / "svc-results", self.work / "reports")
        full = root / "full/summary.json"
        summary = json.loads(full.read_text())
        summary["raw_trace"] = summary["window"]["private"] = self.run_markers.sample("raw_report")
        full.write_text(json.dumps(summary))
        hit = self.cli("query", "svc-results", root, "--select", "full", "--text", "warm-up")
        self.assertEqual(len(hit["hits"]), 1)
        self.assertFalse(self.wire.calls)
        m = self.preview("svc-results", root)
        grant = SCENARIO["synthetic_grants"]["svc-results"]
        self.assertEqual(m["source_revision"], grant["snapshot"].replace("@", ":"))
        self.assertEqual({s["locator"]: s["digest"] for s in m["selected"]}, grant["sha256"])
        done = [{"batch_no": 1, "digest": m["selected"][1]["digest"]}]
        self.wire.claim("svc-results", "runs", run_id="r", policy_rev=7, received=done, **m)
        self.wire.expect("GET", "runs/r", 200, {"state": "uploading", "missing": [0], "received": done})
        self.wire.expect("POST", "runs/r/batches", 200, {"batch_no": 0, "digest": m["selected"][0]["digest"]})
        self.wire.expect("POST", "runs/r/complete", 202)
        result = self.cli("upload", "svc-results", root)
        self.assertEqual((result["uploaded"], result["resumed"]), (1, 1))
        data = base64.b64decode(self.wire.calls[-2]["content"], validate=True)
        self.run_markers.check("cache-b", "summary", data)
        self.assertTrue(data == (FIXTURES / "svc-results/full/summary.json").read_bytes())

    def test_moved_ref_and_self_consistent_forged_locator_send_no_batches(self):
        repo, history = self.enterContext(git_methods())
        original = self.preview("git-methods", repo)
        for locator in ("/outside/fixture.md", "armory/pd/../private.md", "private/unlisted.md", None):
            manifest = json.loads(json.dumps(original))
            if locator:
                manifest["selected"][0]["locator"] = locator
                manifest["manifest_digest"] = manifest_hash(manifest["source_revision"], manifest["selected"])
                category = "integrity"
            else:
                git(repo, "update-ref", "refs/heads/main", history["revised"]["commit"])
                category = "revision_changed"
            self.wire.claim("git-methods", "runs", run_id="r", policy_rev=1, received=[], **manifest)
            self.wire.expect("POST", "runs/r/fail", 204)
            self.cli("upload", "git-methods", repo, error=category)
            self.assertEqual(self.wire.calls[-1], {"lease_epoch": 3, "category": category})

    def test_no_symlink_script_or_unselected_read(self):
        root = shutil.copytree(FIXTURES / "svc-results", self.work / "reports")
        full = root / "full/summary.json"
        full.unlink()
        full.symlink_to(root / "steady/summary.json")
        self.cli("scan", "svc-results", root, "--select", "steady")
        self.cli("scan", "svc-results", root, error="invalid_input")
        self.cli("scan", "svc-results", root, "--select", "../steady", error="invalid_input")
        repo, _ = self.enterContext(git_methods())
        trap = repo / "armory/pd/trap.md"
        trap.symlink_to("../../private/unlisted.md")
        script = trap.with_name("script.md")
        script.write_text("#!/bin/false\n")
        script.chmod(0o755)
        trap.with_name("credentials.md").write_text("Authorization: Bearer " + self.run_markers.marker("raw_report"))
        git(repo, "add", "--", "armory/pd")
        git(repo, "commit", "-qm", "synthetic exclusions")
        self.cli("scan", "git-methods", repo, "--select", "negative")
        self.cli("scan", "git-methods", repo, "--select", "method.trap", error="invalid_input")
        self.cli("scan", "git-methods", repo, "--select", "method.script", error="invalid_input")
        self.cli("scan", "git-methods", repo, "--select", "method.credentials", error="invalid_input")
        self.assertFalse(self.wire.calls)

    def test_new_git_paths_need_explicit_opt_in_and_receipts_are_checked(self):
        repo, _ = self.enterContext(git_methods())
        (repo / "armory/pd/extra.md").write_text("合成验证：核对请求集。\n", encoding="utf-8")
        (repo / "armory/pd/.hidden.md").write_text(self.run_markers.sample("raw_report"))
        git(repo, "add", "--", "armory/pd")
        git(repo, "commit", "-qm", "extra synthetic method")
        default = self.preview("git-methods", repo)
        self.assertEqual([i["asset_id"] for i in default["selected"]], ["negative", "skill"])
        m = self.preview("git-methods", repo, "--select", "method.extra")
        self.assertEqual([i["locator"] for i in m["selected"]], ["armory/pd/extra.md"])
        self.assertEqual(m["selected"][0]["size_bytes"], len("合成验证：核对请求集。\n".encode()))
        wrong = {"batch_no": 0, "digest": "0" * 64}
        self.wire.claim("git-methods", "runs", run_id="r", policy_rev=1, received=[wrong], **m)
        self.cli("upload", "git-methods", repo, "--select", "method.extra", error="invalid_ingest_response")
        self.wire.claim("git-methods", "runs", run_id="r", policy_rev=1, received=[], **m)
        self.wire.expect("POST", "runs/r/batches", 200, wrong)
        self.cli("upload", "git-methods", repo, "--select", "method.extra", error="invalid_ingest_response")
        git(repo, "mv", "armory/pd/extra.md", "armory/pd/moved.md")
        git(repo, "commit", "-qm", "move a synthetic method")
        diff = self.cli("changes", "git-methods", repo, "--since", m["source_revision"])
        change, = diff["changes"]
        self.assertEqual((change["change"], change["from_asset_id"], change["item"]["asset_id"]),
                         ("rename", "method.extra", "method.moved"))

    def test_site_scope_redirect_and_proxy_are_not_fallbacks(self):
        trap = Receiver(self, self.token)
        self.env.update(http_proxy=trap.url, HTTP_PROXY=trap.url, ALL_PROXY=trap.url)
        root = FIXTURES / "svc-results"
        self.wire.expect("GET", "capabilities", 307, Location=trap.url + "/ingest/v1/capabilities")
        self.cli("preview", "svc-results", root, error="ingest_rejected")
        self.wire.claim("svc-results", "previews", preview_id="p", group_id="isolated-lab")
        self.cli("preview", "svc-results", root, error="site_scope_mismatch")
        del self.env["ANTCOLONY_SITE_TOKEN"]
        self.cli("upload", "svc-results", root, error="invalid_site_configuration")
        self.assertFalse(trap.calls)


class SiteListener(LabCase):
    def test_idle_real_site_and_rejection_of_collaboration_bearer(self):
        _, port = self.lab.ingest()
        env = {**self.lab.env, "ANTCOLONY_INGEST_URL": f"http://127.0.0.1:{port}",
               "ANTCOLONY_SITE_TOKEN": self.lab.site("git-methods")}
        for command in ("preview", "upload"):
            result = invoke(command, "git-methods", self.lab.root / "never-opened", env=env)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(json.loads(result.stdout), {"state": "idle"})
        env["ANTCOLONY_SITE_TOKEN"] = self.lab.tokens["route-a"]
        result = invoke("preview", "git-methods", self.lab.root / "never-opened", env=env)
        self.assertEqual(result.returncode, 1)
        self.assertEqual(json.loads(result.stderr), {"error": "ingest_rejected"})
