"""An opt-in, disposable support desk. No external origin, path or case input."""

from hashlib import sha256
import json
import subprocess
from uuid import uuid4

from tests.isolation.git_methods import TRIAGE_BODY, TRIAGE_FILE, triage
from tests.lab.loopback import request, require, wait_for
from tests.lab.sandbox import BIN

SOURCE = "triage-internal"
PUBLISHER = "case-owner"
CORE = "/ant/v1/groups/triage-core"
READERS = ("support-expert", "fde-d", "fde-e")


def edition(revision, version="public-1"):
    """Separate, fixed synthetic text; never derive it from a live internal document."""
    return {
        "basis": {"source_id": SOURCE, "asset_id": "core-12", "version": revision},
        "support_group_id": "fde-support", "readers": list(READERS), "approved": True,
        "ttl_seconds": 3600,
        "case": {
            "evidence": {"source_id": "triage-fde", "asset_id": "latency", "version": version},
            "symptom": "首字延迟升高", "product_version": "v4.2", "environment": "合成服务压测",
            "reproduction": "使用同一请求集合分别统计全程和稳态",
            "cause_status": "hypothesis", "cause": "可能混入了预热请求",
            "steps": ["排除前 60 秒预热", "核对请求集合和统计窗口"], "fix": None,
            "verification": "同一请求集合在同一稳态窗口重算",
            "counterexample": "已排除预热且请求集合一致时不适用", "maintainer": "性能支持组",
        },
    }


def _sessions(lab, port):
    (lab.root / "support").mkdir(mode=0o700)
    for actor in (PUBLISHER, "support-admin", *READERS):
        proof, owner, device = f"proof-{actor}", f"owner-{actor}", f"desk-{actor}"
        lab.sql(lab.proof_sql(proof, actor))
        _, login = request(port, lab.tokens[proof], "/ant/v1/logins",
                           {"device_id": device}, "login", status=201)
        lab.tokens[owner] = login["token"]
        group = "triage-core" if actor == PUBLISHER else "fde-support"
        _, session = request(port, lab.tokens[owner], "/ant/v1/sessions", {
            "device_id": device, "group_id": group, "agent_id": actor,
        }, "session", status=201)
        lab.tokens[actor] = session["token"]
        lab.export_fixture(actor, f"support/{actor}")
        if actor in (PUBLISHER, "support-admin", "support-expert"):
            lab.export_fixture(owner, f"support/{owner}")


def prepare(lab, port):
    """Publish only the pinned demo pair. Limits, opening and every reply are manual."""
    _sessions(lab, port)
    service, ingest = lab.ingest()
    site = lab.site(SOURCE, "triage-core")
    root, revision = lab.stack.enter_context(triage())

    def collect(phase):
        result = subprocess.run(
            [BIN / "ant-collector", phase, "--source", SOURCE, "--root", root, "--revision", revision],
            stdin=subprocess.DEVNULL, capture_output=True, timeout=20, check=True,
            env={**lab.env, "ANTCOLONY_INGEST_URL": f"http://127.0.0.1:{ingest}", "ANTCOLONY_SITE_TOKEN": site},
        )
        return json.loads(result.stdout)

    def owner(path, data=None):
        key = uuid4().hex if data is not None else None
        return request(port, lab.tokens[PUBLISHER], CORE + path, data, key,
                       owner=lab.tokens["owner-case-owner"])[1]

    owner("/sources", {"source_id": SOURCE, "readers": [PUBLISHER]})
    preview = owner("/sources/preview", {"source_id": SOURCE})["preview_id"]
    result = collect("preview")
    base = f"/sources/{SOURCE}"
    manifest = owner(f"{base}/previews/{preview}")
    selected = [{"asset_id": "core-12", "locator": TRIAGE_FILE, "kind": "method",
                 "size_bytes": len(TRIAGE_BODY), "digest": sha256(TRIAGE_BODY).hexdigest()}]
    expected = json.dumps({"source_revision": revision, "selected": selected},
                          sort_keys=True, separators=(",", ":")).encode()
    digest = sha256(expected).hexdigest()
    require(result["preview_id"] == manifest["preview_id"] == preview
            and result["manifest_digest"] == manifest["manifest_digest"] == digest
            and manifest["state"] == "ready" and manifest["source_revision"] == revision
            and manifest["readers"] == [PUBLISHER] and manifest["selected"] == selected,
            "unexpected synthetic support manifest")
    run = owner(f"{base}/approvals", {"preview_id": preview, "manifest_digest": digest,
                                      "readers": [PUBLISHER], "ttl_seconds": 7200})["run_id"]
    result = collect("upload")
    require(result["run_id"] == run and result["state"] == "staged" and result["uploaded"] == 1,
            "unexpected synthetic support upload")
    wait_for(lambda: owner(f"{base}/runs/{run}")["state"] == "published", "support publication timed out")
    released = owner("/triage/releases", edition(revision))
    require(released["status"] == "published", "support edition not published")
    print(f"Support desk sessions: {lab.root}/support/{{support-admin,support-expert,fde-d,fde-e}}")
    print(f"Internal publisher: {lab.root}/support/case-owner")
    print(f"Confirmations: {lab.root}/support/owner-{{support-admin,support-expert,case-owner}}")
    print("Synthetic v4.2 case ready. Administrator approval and expert opening still required.")
    return service
