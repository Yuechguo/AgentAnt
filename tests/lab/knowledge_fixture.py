"""Reusable real collector/ingest handshake, limited to the two synthetic aliases."""

from base64 import b64encode
from functools import cache
from hashlib import sha256
from http.client import HTTPConnection
import json
import re
import subprocess
import uuid

from sandbox import BIN, ROOT
from test_service import GROUP
from tests.contracts.check import json_wire, ref as resolve_ref, spec
from tests.isolation.git_methods import git_methods

SOURCES = GROUP + "/sources"
METHODS = "git-methods"
REPORTS = "svc-results"
READERS = ["route-a", "cache-b"]
SEARCH = GROUP + "/knowledge/search"


def asset(pin, task=None):
    url = f"{GROUP}/assets/{pin['asset_id']}/versions/{pin['version']}?source_id={pin['source_id']}"
    return url if not task else f"{url}&task_id={task}"


def ref(hit):
    return {k: hit[k] for k in ("source_id", "asset_id", "version")}


@cache
def responses():
    doc = spec("ingest")
    return [(re.compile(re.sub(r"\{\w+\}", "[^/]+", path)), code, json_wire(doc, item))
            for path, methods in doc["paths"].items() for op in methods.values()
            for code, response in op["responses"].items()
            for item in [resolve_ref(doc, response["$ref"]) if "$ref" in response else response]
            if "content" in item]


class Source:
    def __init__(self, case, source, port, task="t-42", readers=READERS, stage="revised"):
        self.case, self.lab, self.source, self.port = case, case.lab, source, port
        self.owner = self.lab.owner("a" if source == METHODS else "b")
        self.actor = "route-a" if source == METHODS else "cache-b"
        self.token = self.lab.site(source)
        self.url = SOURCES + "/" + source
        self.binding = {"source_id": source, "readers": list(readers)}
        if source == METHODS:
            self.root, self.history = case.enterContext(git_methods())
            self.move(stage)
        else:
            assert source == REPORTS
            self.root = ROOT / "tests/fixtures/svc-results"
            self.binding["task_id"] = task

    def move(self, stage):
        # Change only the ref of this new disposable repository. The collector
        # must read the commit tree; the working tree still has the deletion.
        revision = self.history[stage]["commit"]
        subprocess.run(["git", "-C", self.root, "update-ref", "refs/heads/main", revision],
                       env={**self.lab.env, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"},
                       check=True, timeout=8)

    def collect(self, phase, expect=0, *, args=()):
        env = {**self.lab.env, "ANTCOLONY_SITE_TOKEN": self.token,
               "ANTCOLONY_INGEST_URL": f"http://127.0.0.1:{self.port}"}
        proc = subprocess.run([BIN / "ant-collector", phase, "--source", self.source, "--root", self.root, *args],
                              env=env, capture_output=True, text=True, timeout=30)
        self.case.assertNotIn(self.token, proc.stderr + proc.stdout)
        self.case.assertEqual(proc.returncode, expect, (phase, proc.stderr[:100]))
        return json.loads(proc.stdout or proc.stderr)

    def site(self, path, data=None, status=200, *, method="POST", token=None, key=None):
        path = "/ingest/v1" + path
        headers = {"Authorization": "Bearer " + (token or self.token), "Content-Type": "application/json"}
        if method == "POST":
            headers["Idempotency-Key"] = key or str(uuid.uuid4())
        conn = HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            conn.request(method, path, None if data is None else json.dumps(data), headers)
            with conn.getresponse() as result:
                raw = result.read()
                self.case.assertEqual(result.status, status, (path, raw[:110] if result.status >= 400 else ""))
                if status in (202, 204):
                    self.case.assertFalse(raw)
                    return None
                value = json.loads(raw)
                schema = next(v for pattern, code, v in responses()
                              if pattern.fullmatch(path) and code == ("default" if status >= 400 else str(status)))
                self.case.assertTrue(schema.is_valid(value), path)
                return value
        finally:
            conn.close()

    def write(self, path, data, key=None, **kw):
        return self.case.request(path, self.actor, data, key or str(uuid.uuid4()), owner=self.owner, **kw)

    def preview(self, register=True):
        if register:
            self.write(SOURCES, self.binding)
            work = self.write(SOURCES + "/preview", {"source_id": self.source})
        else:
            work = self.write(self.url + "/sync", {})
        metadata = self.collect("preview")
        self.case.assertEqual(metadata["preview_id"], work["preview_id"])
        view = self.case.request(f"{self.url}/previews/{work['preview_id']}", self.actor, owner=self.owner)
        self.case.assertEqual(view["state"], "ready")
        self.case.assertEqual(view["manifest_digest"], metadata["manifest_digest"])
        self.case.assertNotIn("body", json.dumps(view))
        self.manifest = view
        self.approval = {"preview_id": work["preview_id"], "manifest_digest": view["manifest_digest"],
                         "readers": self.binding["readers"], "ttl_seconds": 1200}
        return view

    def approve(self):
        key = str(uuid.uuid4())
        result = self.write(self.url + "/approvals", self.approval, key)
        self.case.assertEqual(self.write(self.url + "/approvals", self.approval, key), result)
        self.run = str(uuid.UUID(result["run_id"]))
        self.run_path = "/runs/" + self.run
        return self.run

    def progress(self):
        return self.case.request(self.url + self.run_path, self.actor, owner=self.owner)

    def wait(self, state="published"):
        self.case.wait_sql(f"SELECT state FROM job_runs WHERE run_id='{self.run}'", state)
        result = self.progress()
        self.case.assertEqual(result["state"], state)
        return result

    def publish(self, register=True):
        self.preview(register)
        self.approve()
        result = self.collect("upload")
        self.case.assertEqual(result["state"], "staged")
        self.case.assertEqual(result["run_id"], self.run)
        self.wait()
        return self.manifest["source_revision"]

    def batch(self, epoch, number=0):
        item = self.manifest["selected"][number]
        assert self.source == REPORTS and item["locator"] in ("full/summary.json", "steady/summary.json")
        raw = (self.root / item["locator"]).read_bytes()
        digest = sha256(raw).hexdigest()
        self.case.assertEqual(digest, item["digest"])
        return {"lease_epoch": epoch, "batch_no": number, "digest": digest,
                "content": b64encode(raw).decode("ascii")}
