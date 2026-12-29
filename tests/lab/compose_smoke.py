"""Check all profiles; start only a fresh, randomly named local Compose project."""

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
    get(port, kit + "skills/agentant/SKILL.md")
    for old in ("agentant-install", "agentant-collaboration"):
        get(port, f"{kit}skills/{old}/SKILL.md", 404)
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


def compose(*args, project=None, mode="local", settings=None, capture=False, check=True):
    env = {k: v for k, v in os.environ.items() if not k.startswith(("COMPOSE_", "AGENTANT_"))}
    cmd = ["docker", "compose", "--env-file", "/dev/null", "-f", "docker-compose.yml"]
    if mode != "local":
        require(args[0] == "config", "Cross-host profiles are configuration-only tests")
        cmd += ["-f", f"deploy/compose/{mode}.yml"]
        env.update(settings or {})
    if project:
        cmd += ["-p", project]
        env["AGENTANT_PORT"] = "0"  # Docker allocates a free loopback port
    return subprocess.run([*cmd, *args], cwd=ROOT, env=env, check=check, capture_output=capture,
                          text=True, stdin=subprocess.DEVNULL)


def check_config():
    https = {"AGENTANT_TEAM_DIR": "/etc/agentant-test", "AGENTANT_HTTPS_IP": "192.0.2.10"}
    intranet = {**https, "AGENTANT_INTRANET_ORIGIN": "https://agentant.example.internal"}
    for missing in intranet:
        settings = {k: v for k, v in intranet.items() if k != missing}
        result = compose("config", "--quiet", mode="intranet", settings=settings, capture=True, check=False)
        require(result.returncode != 0 and missing in result.stderr, f"Expected required input: {missing}")

    result = compose("config", "--quiet", mode="intranet-http", capture=True, check=False)
    require(result.returncode != 0 and "AGENTANT_HTTP_IP" in result.stderr, "Missing explicit HTTP address")
    http = {"AGENTANT_HTTP_IP": "192.168.10.25"}
    for mode, project, settings in (("local", "agentant", {}),
                                    ("enterprise", "agentant-enterprise", https),
                                    ("intranet", "agentant-intranet", intranet),
                                    ("intranet", "agentant-intranet", {**intranet, "AGENTANT_GROUP_KEY_JOIN": "1"}),
                                    ("intranet-http", "agentant-intranet", http),
                                    ("intranet-http", "agentant-intranet",
                                     {**http, "AGENTANT_PORT": "9090", "AGENTANT_GROUP_KEY_JOIN": "1"})):
        cfg = json.loads(compose("config", "--format", "json", mode=mode, settings=settings, capture=True).stdout)
        require(cfg["name"] == project, "Unexpected Compose project")
        for volume in ("pgdata", "pgsocket"):
            require(cfg["volumes"][volume]["name"] == f"{project}_{volume}",
                    "Deployment profiles must not share storage")
        services = cfg["services"]
        gateway = services["gateway"]
        proxy = services["proxy"]["environment"]
        realm = "intranet" if mode == "intranet-http" else mode
        require(services["migrate"]["environment"]["AGENTANT_DEPLOYMENT"] == realm, "Wrong issuer")
        require(gateway["network_mode"] == "service:proxy" and proxy["AGENTANT_BIND"] == "127.0.0.1:8787",
                "Missing loopback connection")
        require(gateway["read_only"] and gateway["user"] == "101:101", "Unsafe gateway privileges")
        require(services["db"]["network_mode"] == "none", "Database must not be on the application network")
        require(any(v["source"] == "pgdata" and v["target"] == "/var/lib/postgresql/data"
                    for v in services["db"]["volumes"]), "Missing PostgreSQL data volume")
        published = [(name, p["host_ip"], str(p["published"]), p["target"], p["protocol"])
                     for name, s in services.items() for p in s.get("ports", [])]
        host, port, target = ("127.0.0.1", "8787", 8080) if mode == "local" else ("192.0.2.10", "443", 8443)
        if mode == "intranet-http":
            host, port, target = settings["AGENTANT_HTTP_IP"], settings.get("AGENTANT_PORT", "8787"), 8080
        require(published == [("proxy", host, port, target, "tcp")], "Unexpected published port")
        for s, uid in (("proxy", "10001:70"), ("worker", "10002:70")):
            require(services[s]["depends_on"]["migrate"]["condition"] == "service_completed_successfully",
                    "Service can start without migration")
            require(services[s]["user"] == uid and services[s]["image"] == services["migrate"]["image"],
                    "Unexpected service identity or build")
            require(all(v["read_only"] and v["source"] != "pgdata" for v in services[s]["volumes"]),
                    "Unexpected write or data access")
        require(("AGENTANT_SSO_CONFIG" in proxy) == (mode == "enterprise"), "Unexpected SSO mode")
        expected = settings.get("AGENTANT_GROUP_KEY_JOIN", "0") if realm == "intranet" else None
        require(proxy.get("AGENTANT_GROUP_KEY_JOIN") == expected, "Unexpected group-key policy")
        require(proxy.get("AGENTANT_INTRANET_ORIGIN") == settings.get("AGENTANT_INTRANET_ORIGIN"),
                "Unexpected intranet origin")
        require(proxy.get("AGENTANT_INTRANET_HTTP_ORIGIN") ==
                (f"http://{host}:{port}" if mode == "intranet-http" else None), "Unexpected HTTP origin")
        mounts = {v["target"]: v for v in gateway["volumes"]}
        if realm == "intranet":
            require([v["source"] for v in services["proxy"]["volumes"]] == ["pgsocket"],
                    "Intranet proxy must not mount TLS or IdP files")
            shared = mounts["/etc/nginx/agentant-intranet"]
            require(shared["read_only"] and Path(shared["source"]).resolve() == ROOT / "deploy/compose/intranet",
                    "Missing shared intranet gateway policy")
        if mode == "intranet-http":
            conf = mounts["/etc/nginx/agentant.conf"]
            require(conf["read_only"] and Path(conf["source"]).resolve() == ROOT / "deploy/compose/intranet-http.conf"
                    and "/etc/agentant/tls" not in mounts, "HTTP gateway must not require TLS files")
        if mode in ("intranet", "enterprise"):
            for dest, src in (("/etc/nginx/agentant.conf", "gateway.conf"), ("/etc/agentant/tls", "tls")):
                mount = mounts[dest]
                require(mount["type"] == "bind" and mount["source"] == f"/etc/agentant-test/{src}"
                        and mount["read_only"] and not mount["bind"].get("create_host_path"),
                        "HTTPS gateway requires existing read-only private files")
    print("Compose: local, enterprise, intranet HTTPS and intranet HTTP configurations OK")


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
