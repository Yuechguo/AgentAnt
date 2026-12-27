"""Exercise only a fresh, randomly named local Compose project, never an existing stack."""

from contextlib import closing
import hashlib
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import secrets
import subprocess
import sys

from loopback import opened, request, require, wait_for


ROOT = Path(__file__).resolve().parents[2]
GROUP = "/ant/v1/groups/fde-demo"
MESSAGE = {"target": {"kind": "agent", "id": "teams-agent"},
           "type": "question", "body": "Can you confirm DEMO-101?"}


def get(port, path, status=200):
    with closing(HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
        conn.request("GET", path)
        with conn.getresponse() as res:
            require(res.status == status, f"Unexpected status for {path}: {res.status}")
            return res.read()


def first_start(port, ticket):
    """Same black-box assertions for the native and containerized deployments."""
    require(json.loads(get(port, "/readyz"))["status"] == "ready", "Proxy not ready")
    get(port, "/console/")
    get(port, "/console/install/")
    kit = "/console/install/"
    release = json.loads(get(port, kit + "release.json"))
    require(hashlib.sha256(get(port, kit + "agentant")).hexdigest() == release["sha256"],
            "Install kit does not match the CLI")
    for skill in ("agentant", "agentant-install", "agentant-collaboration"):
        get(port, f"{kit}skills/{skill}/SKILL.md")
    get(port, "/ingest/v1", 404)
    get(port, "/model/v1", 404)
    get(port, GROUP + "/inbox", 401)

    # Exercise both local entry points: CLI proof -> owner login -> Agent,
    # and a browser session. Keep credentials out of argv and diagnostics.
    device = {"device_id": "compose-test"}
    _, login = request(port, ticket("proof", "fde"), "/ant/v1/logins", device, "login", status=201)
    _, session = request(port, login["token"], "/ant/v1/sessions",
                         dict(device, group_id="fde-demo", agent_id="fde"), "issue", status=201)
    sender, recipient = session["token"], ticket("session", "teams-agent")
    with opened(port, recipient, "/ant/v1/events") as conn, conn.getresponse() as stream:
        require(stream.status == 200, "SSE subscription failed")
        _, sent = request(port, sender, GROUP + "/messages", MESSAGE, "ask", status=201)
        require(stream.readline().startswith(b"id: "), "Missing SSE id")
        require(stream.readline().startswith(b"data: "), "Missing SSE hint")
    return sender, recipient, sent["message_id"]


def after_restart(port, sender, recipient, message_id):
    _, replay = request(port, sender, GROUP + "/messages", MESSAGE, "ask", status=201)
    require(replay["message_id"] == message_id, "Lost idempotency receipt on restart")
    _, inbox = request(port, recipient, GROUP + "/inbox?pending=true")
    require([d["message_id"] for d in inbox["deliveries"]] == [message_id],
            "Missing or duplicated delivery after restart")
    answer = {"target": {"kind": "agent", "id": "fde"}, "type": "answer",
              "body": "Confirmed.", "reply_to": message_id}
    _, reply = request(port, recipient, GROUP + "/messages", answer, "reply", status=201)
    require(reply["thread_id"] == replay["thread_id"], "Thread did not survive restart")


def compose(*args, project=None, enterprise=False, capture=False, check=True):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("COMPOSE_", "AGENTANT_"))}
    cmd = ["docker", "compose", "--env-file", "/dev/null", "-f", "docker-compose.yml"]
    if enterprise:
        # Used only with `config`. Never contact, create, or mount these paths.
        cmd += ["-f", "deploy/compose/enterprise.yml"]
        env.update(AGENTANT_TEAM_DIR="/etc/agentant-test", AGENTANT_HTTPS_IP="192.0.2.10")
    if project:
        cmd += ["-p", project]
        env["AGENTANT_PORT"] = "0"  # Docker allocates a free loopback port
    return subprocess.run([*cmd, *args], cwd=ROOT, env=env, check=check, capture_output=capture,
                          text=True, stdin=subprocess.DEVNULL)


def check_config():
    def config(enterprise):
        return json.loads(compose("config", "--format", "json", enterprise=enterprise, capture=True).stdout)
    local, enterprise = config(False), config(True)
    for volume in ("pgdata", "pgsocket"):
        require(local["volumes"][volume]["name"] != enterprise["volumes"][volume]["name"],
                "Deployment profiles must not share storage")
    for cfg, mode, host, port in ((local, "local", "127.0.0.1", "8787"),
                                  (enterprise, "enterprise", "192.0.2.10", "443")):
        services = cfg["services"]
        require(services["migrate"]["environment"]["AGENTANT_DEPLOYMENT"] == mode, "Wrong issuer")
        require(services["gateway"]["network_mode"] == "service:proxy", "Missing loopback connection")
        require(services["db"]["network_mode"] == "none", "Database must not be on the application network")
        require(any(v["source"] == "pgdata" and v["target"] == "/var/lib/postgresql/data"
                    for v in services["db"]["volumes"]), "Missing PostgreSQL data volume")
        published = [(name, p["host_ip"], str(p["published"]))
                     for name, s in services.items() for p in s.get("ports", [])]
        require(published == [("proxy", host, port)], "Unexpected published port")
        for s, uid in (("proxy", "10001:70"), ("worker", "10002:70")):
            require(services[s]["depends_on"]["migrate"]["condition"] == "service_completed_successfully",
                    "Service can start without migration")
            require(services[s]["user"] == uid and services[s]["image"] == services["migrate"]["image"],
                    "Unexpected service identity or build")
            require(all(v["read_only"] and v["source"] != "pgdata" for v in services[s]["volumes"]),
                    "Unexpected write or data access")
        require(("AGENTANT_SSO_CONFIG" in services["proxy"]["environment"]) == (mode == "enterprise"),
                "Unexpected server login mode")
    print("Compose: local and enterprise configurations OK")


def smoke():
    project = "agentant-smoke-" + secrets.token_hex(8)

    def run(*args, **kwargs):
        return compose(*args, project=project, **kwargs)

    def db(*args):
        return run("exec", "-T", "db", *args, capture=True).stdout.strip()

    def port():
        addr = run("port", "proxy", "8080", capture=True).stdout.strip()
        require(addr.startswith("127.0.0.1:"), "Expected a loopback-only port")
        return int(addr.split(":")[1])

    try:
        # A new checkout must build on first use without an explicit --build.
        run("up", "-d", "--wait", "--wait-timeout", "120")
        denied = run("exec", "-T", "--user", "10002:70", "db", "psql", "-Xw", "-U", "ant_proxy",
                     "-d", "agentant", "-c", "SELECT 1", capture=True, check=False)
        require(denied.returncode != 0 and "Peer authentication failed" in denied.stderr,
                "Worker UID must not select the proxy database identity")
        state = first_start(port(), lambda kind, agent: db("agentant-local", kind, agent))
        wait_for(lambda: db("psql", "-XqAtw", "-d", "agentant", "-c",
                            "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL") == "0",
                 "Worker did not process notifications")
        run("down")
        run("up", "-d", "--no-build", "--pull", "never", "--wait", "--wait-timeout", "120")
        after_restart(port(), *state)
        print("Compose: client kit, peer roles, messaging, SSE, worker and persisted replay OK")
    finally:
        # Never apply --volumes or image removal to the operator's project.
        run("down", "--volumes", "--rmi", "local")
        # --rmi local skips explicitly tagged images. Remove only this run's
        # application tag, leaving shared base images and the gateway intact.
        app = project + "-app:local"
        if subprocess.run(["docker", "image", "inspect", app], capture_output=True).returncode == 0:
            subprocess.run(["docker", "image", "rm", "--no-prune", app], check=True)


if __name__ == "__main__":
    check_config()
    if sys.argv[1:] == ["--run"]:
        smoke()
    elif sys.argv[1:]:
        raise SystemExit("Usage: compose_smoke.py [--run]")
