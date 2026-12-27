"""Disposable PG16, synthetic access tokens, and two loopback TLS servers only."""

import base64
from contextlib import closing, contextmanager
from http.client import HTTPConnection, HTTPSConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import re
import secrets
import ssl
import subprocess
import tempfile
import threading
import time
import unittest
from urllib.parse import parse_qs, quote_plus, urlencode

from sandbox import BIN, ROOT, clean_env
from test_service import EVENTS, GROUP, INBOX, SEND, LabCase, message
from test_workflows import REGISTRY, RUNTIME, TRIGGERS, service, spec

HOST = "127.0.0.1"
LOGINS = "/ant/v1/logins"
SESSIONS = "/ant/v1/sessions"
AGENTS = "/ant/v1/me/agents"
DEVICE = {"device_id": "desk"}


@contextmanager
def https(root, name, handler):
    """Fresh independent private CA + IP SAN leaf. Never disable peer checks."""
    directory = root / name
    directory.mkdir(mode=0o700)

    def openssl(*args):
        subprocess.run(["openssl", *args], cwd=directory, env=clean_env(root), check=True,
                       timeout=15, stdin=subprocess.DEVNULL, capture_output=True)

    key = ["-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes"]
    openssl("req", *key, "-x509", "-days", "1", "-subj", "/CN=Disposable CA",
            "-addext", "basicConstraints=critical,CA:TRUE", "-keyout", "ca.key", "-out", "ca.pem")
    openssl("req", *key, "-new", "-subj", "/CN=loopback",
            "-addext", "subjectAltName=IP:127.0.0.1", "-addext", "extendedKeyUsage=serverAuth",
            "-keyout", "leaf.key", "-out", "leaf.csr")
    openssl("x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key",
            "-CAcreateserial", "-copy_extensions", "copy", "-days", "1", "-out", "leaf.pem")
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(directory / "leaf.pem", directory / "leaf.key")
    with ThreadingHTTPServer((HOST, 0), handler) as server:
        server.socket = context.wrap_socket(server.socket, server_side=True)
        server.ca = directory / "ca.pem"
        server.ca.chmod(0o644)
        server.origin = f"https://{HOST}:{server.server_port}"
        server.calls = []
        thread = threading.Thread(target=server.serve_forever, args=(0.05,), daemon=True)
        thread.start()
        try:
            yield server
        finally:
            server.shutdown()
            thread.join(timeout=5)


class Quiet(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, status, body, media="application/json", redirect=None):
        self.send_response(status)
        self.send_header("Content-Type", media)
        self.send_header("Content-Length", str(len(body)))
        if redirect:
            self.send_header("Location", redirect)
        self.end_headers()
        self.wfile.write(body)


class IdP(Quiet):
    def do_POST(self):
        s = self.server
        s.calls.append(self.path)
        form = parse_qs(self.rfile.read(int(self.headers["Content-Length"])).decode("ascii"))
        if (self.path != "/introspect" or self.headers.get("Authorization") != s.basic
                or self.headers.get_content_type() != "application/x-www-form-urlencoded"
                or any(h in self.headers for h in ("X-Owner-Authorization", "X-Forwarded-User",
                                                    "X-AgentAnt-Ingress", "Idempotency-Key"))
                or form != {"token": [s.access], "token_type_hint": ["access_token"]}):
            return self.reply(403, b"{}")
        data = s.claims if isinstance(s.claims, bytes) else json.dumps(s.claims).encode()
        self.reply(s.status, data, "application/json; charset=utf-8",
                   s.origin + "/must-not-follow" if s.status == 307 else None)


@contextmanager
def issuer(root):
    with https(root, "idp", IdP) as s:
        s.status = 200
        s.access = "synthetic." + secrets.token_urlsafe(288)  # larger than a local bearer
        secret = secrets.token_hex(24) + "+:="
        s.basic = "Basic " + base64.b64encode(("resource:" + quote_plus(secret)).encode()).decode()
        s.config = {"issuer": s.origin + "/tenant", "introspection_endpoint": s.origin + "/introspect",
                    "client_id": "approved-cli", "audience": "agentant", "required_scope": "agentant.login",
                    "introspection_client_id": "resource", "introspection_client_secret": secret,
                    "max_login_seconds": 300, "ca_file": str(s.ca)}
        s.claims = {"active": True, "sub": "stable-123", "iss": s.config["issuer"],
                    "aud": ["another", "agentant"], "client_id": "approved-cli", "token_type": "Bearer",
                    "scope": "read agentant.login", "exp": int(time.time()) + 7200}
        yield s


class Gateway(Quiet):
    """TLS test transport, not an nginx emulator. Forward to one loopback port."""

    def forward(self):
        s = self.server
        s.calls.append(self.path)
        if s.redirect:
            return self.reply(307, b"{}", redirect=s.redirect)
        headers = {k: self.headers[k] for k in ("Authorization", "X-Owner-Authorization", "Content-Type",
                                                "Accept", "Idempotency-Key", "If-Match", "Last-Event-ID")
                   if k in self.headers}
        headers["X-AgentAnt-Ingress"] = "enterprise"
        payload = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        with closing(HTTPConnection(HOST, s.backend, timeout=10)) as conn:
            conn.request(self.command, self.path, payload or None, headers)
            with conn.getresponse() as response:
                media = response.getheader("Content-Type", "")
                if self.path == EVENTS and response.status == 200:
                    # Only one complete notification, just like watch --once.
                    data = b"".join(response.readline() for _ in range(3))
                else:
                    data = response.read()
                self.reply(response.status, data, media)

    do_GET = do_POST = do_DELETE = forward


class Transport(unittest.TestCase):
    def test_synthetic_introspection_tls(self):
        root = Path(self.enterContext(tempfile.TemporaryDirectory(dir="/tmp")))
        provider = self.enterContext(issuer(root))
        with closing(HTTPSConnection(HOST, provider.server_port, timeout=5)) as client:
            with self.assertRaises(ssl.SSLCertVerificationError):
                client.connect()
        context = ssl.create_default_context(cafile=provider.ca)
        with closing(HTTPSConnection(HOST, provider.server_port, context=context, timeout=5)) as client:
            client.request("POST", "/introspect",
                           urlencode({"token": provider.access, "token_type_hint": "access_token"}),
                           {"Authorization": provider.basic, "Content-Type": "application/x-www-form-urlencoded"})
            with client.getresponse() as response:
                self.assertEqual(response.status, 200)
                self.assertEqual(json.loads(response.read()), provider.claims)

    def test_ingress_allowlist_and_stream_settings(self):
        # Check the shipped route expressions, not just the loopback TLS shim.
        config = (ROOT / "deploy/agentant-tls.nginx.conf").read_text()
        deny, allow = re.findall(r"^\s*location ~ (\S+)", config, re.MULTILINE)
        for path in (LOGINS, EVENTS, RUNTIME + "/service/heartbeat", RUNTIME + "/service/requests"):
            self.assertRegex(path, allow)
            self.assertNotRegex(path, deny)
        for path in ("/ingest/v1/runs/claim", "/model/v1/chat/completions", "/console/", "/readyz"):
            self.assertNotRegex(path, allow)
        self.assertRegex(GROUP + "/models/traces", deny)
        for directive in ("proxy_buffering off;", "proxy_next_upstream off;", "proxy_pass_request_headers off;",
                          "proxy_set_header Last-Event-ID $http_last_event_id;",
                          "proxy_set_header X-AgentAnt-Ingress enterprise;", "location / { return 404; }"):
            self.assertIn(directive, config)


class Federation(LabCase):
    def setUp(self):
        super().setUp()
        self.lab_port = self.port
        self.idp = self.enterContext(issuer(self.lab.root))
        self.lab.tokens["external"] = self.idp.access
        self.lab.export_fixture("external")
        self.config = self.lab.root / "sso.json"
        self.config.touch(mode=0o600)
        self.config.write_text(json.dumps(self.idp.config))
        self.options = {"AGENTANT_SSO_CONFIG": str(self.config), "HTTPS_PROXY": "http://127.0.0.1:1"}
        self.provision()
        _, self.port = self.lab.proxy(**self.options)

    def provision(self, owner="user-a", subject="stable-123"):
        self.sql(f"""INSERT INTO federated_subjects(issuer,subject_hash,workspace_id,owner_id)
            VALUES ('{self.idp.config['issuer']}',sha256(convert_to('{subject}','UTF8')),'lab','{owner}')""")

    def gateway(self):
        edge = self.enterContext(https(self.lab.root, "service", Gateway))
        edge.backend, edge.redirect = self.port, None
        return edge

    def tls_cli(self, env, *args, body=None, status=0):
        if body is not None:
            args = (*args, "--input", "-")
        result = subprocess.run([BIN / "agentant", *args], cwd=ROOT, env=env,
                                input=json.dumps(body) if body is not None else "",
                                capture_output=True, text=True, timeout=20)
        output = result.stdout + result.stderr
        self.assertFalse(any(t in output for t in (*self.lab.tokens.values(), '"token"', "aart_")))
        self.assertEqual(result.returncode, status, f"unexpected exit for {args[0]}")
        return json.loads(output)

    def exchange(self, actor="external", key="login", status=201, **kwargs):
        return self.request(LOGINS, actor, DEVICE, key, status=status, **kwargs)

    def credentials(self, agent="route-a"):
        login = self.exchange()
        self.lab.tokens["owner"] = login.pop("token")
        session = self.request(SESSIONS, "owner", {**DEVICE, "agent_id": agent, "group_id": "pd-routing"},
                               "issue", status=201)
        self.lab.tokens["session"] = session.pop("token")
        return login, session

    def test_revalidate_replays_cap_expiry_and_disable_mapping(self):
        end = int(time.time()) + 180
        self.idp.claims.update(exp=end, aud="agentant")
        login, session = self.credentials()
        self.assertEqual((login["owner_id"], login["expires_at"], session["expires_at"]), ("user-a", end, end))
        self.request(INBOX, "session")
        self.request(AGENTS, "owner", port=self.lab_port, status=401)
        self.request(INBOX, "session", port=self.lab_port, status=401)
        self.request(INBOX, "route-a", status=401)
        self.request(AGENTS, self.lab.owner("a"), status=401)
        _, second = self.lab.proxy(**self.options)
        self.assertEqual(self.exchange(port=second), login)
        self.request(LOGINS, "external", {"device_id": "elsewhere"}, "login", status=409)
        self.idp.claims["active"] = False
        self.exchange(status=401)
        self.idp.claims["active"] = True
        self.assertEqual(self.sql("SELECT count(*) FROM owner_logins WHERE federation_id IS NOT NULL"), "1")
        self.sql(f"""SET ROLE ant_proxy; SET agentant.issuer='{self.idp.config['issuer']}';
            DO $$ BEGIN UPDATE federated_subjects SET revoked_at=now();
              RAISE EXCEPTION 'proxy updated a subject';
            EXCEPTION WHEN insufficient_privilege THEN NULL; END $$;
            RESET ROLE; UPDATE federated_subjects SET revoked_at=clock_timestamp()""")
        self.exchange(status=401)
        self.provision()  # A new mapping cannot revive old credentials.
        self.request(AGENTS, "owner", status=401)
        self.request(INBOX, "session", port=second, status=401)
        self.exchange(status=404)
        self.sql("UPDATE people SET active=false WHERE owner_id='user-a'")
        self.exchange(key="fresh", status=401)
        audit = self.sql("SELECT row_to_json(e) FROM identity_events e") + (self.lab.root / "service.log").read_text()
        self.assertFalse(any(t in audit for t in self.lab.tokens.values()))
        self.assertNotIn(self.idp.config["introspection_client_secret"], audit)
        self.assertNotIn("stable-123", audit)

    def test_only_valid_access_claims_no_fallback_or_redirect(self):
        spoof = {"X-Forwarded-User": "user-b", "X-Remote-User": "user-c", "X-Forwarded-Email": "test"}
        self.exchange(actor=None, headers=spoof, status=401)
        self.exchange(actor="user-a", headers=spoof, status=401)
        self.exchange(actor="external", port=self.lab_port, status=401)
        self.request(LOGINS, "external", {**DEVICE, "owner_id": "user-a"}, "spoof", status=400)
        self.assertFalse(self.idp.calls)
        now = int(time.time())
        valid = self.idp.claims
        for bad in ({"active": False}, {"active": "true"}, {"iss": valid["iss"] + "/"},
                    {"exp": now}, {"exp": None}, {"iat": now + 600}, {"nbf": now + 600},
                    {"aud": ["not-agentant"]}, {"client_id": "other"}, {"sub": "user-a"},
                    {"token_type": "refresh_token"}, {"token_use": "refresh"},
                    {"scope": "agentant.login.more"}, {"cnf": {"jkt": "test"}}):
            self.idp.claims = {**valid, **bad}
            self.exchange(headers=spoof, status=401)
        self.idp.claims = {"active": False}
        self.exchange(status=401)
        self.idp.claims = b"x" * 16385
        self.exchange(status=503)
        self.idp.claims = valid
        self.idp.status = 307
        before = len(self.idp.calls)
        self.exchange(status=503)
        self.assertEqual(self.idp.calls[before:], ["/introspect"])
        self.idp.status = 200
        self.assertEqual(self.sql("SELECT count(*) FROM owner_logins"), "0")
        result = self.exchange(headers=spoof)
        self.assertEqual(result["owner_id"], "user-a")
        self.assertGreater(result["expires_at"], now)
        self.assertLessEqual(result["expires_at"], int(time.time()) + 300)

    def test_runtime_bearer_is_never_introspected(self):
        self.sql("UPDATE federated_subjects SET revoked_at=clock_timestamp()")
        self.provision("user-b")
        self.credentials("cache-b")
        pub = self.request(REGISTRY, "session", service(mode="delegated"), "publish", owner="owner")
        sid = pub["service_id"]
        grant = self.request(RUNTIME + "/grants", "session",
                             {"service_id": sid, "max_calls": 1, "ttl_seconds": 90}, "grant", owner="owner")
        self.lab.tokens["runtime"] = grant.pop("token")
        edge = self.gateway()
        tls = ssl.create_default_context(cafile=edge.ca)
        with closing(HTTPSConnection(HOST, edge.server_port, context=tls, timeout=10)) as client:
            client.request("GET", f"{RUNTIME}/{sid}/requests",
                           headers={"Authorization": "Bearer " + self.lab.tokens["runtime"]})
            with client.getresponse() as response:
                self.assertEqual(response.status, 200)
                self.assertEqual(json.loads(response.read())["requests"], [])
        self.lab.tokens["unknown"] = "aart_" + secrets.token_hex(32)
        for actor in ("runtime", "unknown", "owner", "session", "user-a"):
            self.exchange(actor, status=401)
        self.assertEqual(self.idp.calls, ["/introspect"])
        queue = f"{RUNTIME}/{sid}/requests"
        self.request(queue, "runtime", port=self.lab_port, status=401)
        self.sql("UPDATE federated_subjects SET revoked_at=clock_timestamp() WHERE revoked_at IS NULL")
        self.provision("user-b")
        self.request(queue, "runtime", status=401)

    def test_revoked_federated_approval_does_not_run_under_a_lab_clock_or_a_new_mapping(self):
        self.credentials()
        sid = self.request(REGISTRY, "cache-b", service(), "offer", port=self.lab_port,
                           owner=self.lab.owner("b"))["service_id"]
        self.request(f"{REGISTRY}/{sid}/heartbeat", "cache-b", {"accepting": True, "load": 0},
                     "alive", port=self.lab_port)
        template = {"workflow": spec(), "on": {"kind": "timer", "at": int(time.time()) + 60},
                    "ttl_seconds": 300, "count": 1}
        self.request(TRIGGERS, "session", template, "timer", owner="owner")
        self.assertEqual(len(self.request(TRIGGERS, "session")["triggers"]), 1)
        self.assertEqual(self.request(TRIGGERS, "route-a", port=self.lab_port)["triggers"], [])
        self.sql("UPDATE federated_subjects SET revoked_at=clock_timestamp()")
        self.provision()
        self.assertEqual(self.sql(f"""SET ROLE ant_proxy; SET agentant.issuer='{self.idp.config['issuer']}';
            SELECT count(*) FROM workflow_triggers WHERE status='active'"""), "0")

    def test_two_https_owners_and_one_offline_delegation_without_a_personal_session(self):
        edge = self.gateway()

        def profile(name):
            home = self.lab.root / name
            home.mkdir(mode=0o700)
            env = {**self.lab.env, "HOME": str(home), "AGENTANT_TRUSTED_ORIGIN": edge.origin,
                   "AGENTANT_CA_FILE": str(edge.ca)}
            return lambda *args, **kwargs: self.tls_cli(env, *args, **kwargs)

        caller, provider, delegate = map(profile, ("caller", "provider", "delegate"))
        caller("login", "--device", "desk-a", "--access-token-file", self.lab.root / "external")
        caller("init", "--group", "pd-routing", "--agent", "route-a")
        # Exchange a different fixture subject and proof at the same pinned issuer.
        self.provision("user-b", "stable-456")
        self.idp.claims["sub"] = "stable-456"
        self.idp.access = self.lab.tokens["external-b"] = "synthetic." + secrets.token_urlsafe(288)
        self.lab.export_fixture("external-b")
        owner = provider("login", "--device", "desk-b", "--access-token-file",
                         self.lab.root / "external-b")["login_id"]
        provider("init", "--group", "pd-routing", "--agent", "cache-b")
        sid = provider("--confirm-owner", owner, "registry", "publish", "--key", "offer",
                       body=service(mode="delegated"))["service_id"]
        grant = self.lab.root / "delegate" / "grant"
        provider("--confirm-owner", owner, "runtime", "grant", sid, "--key", "issue",
                 "--max-calls", "2", "--ttl-seconds", "120", "--grant-file", grant)
        provider("registry", "heartbeat", sid, "--key", "online", body={"accepting": True, "load": 0})
        provider("logout")
        run = caller("workflow", "start", "--key", "ask", body=spec())["run_id"]
        policy = {"mode": "delegated", "service_id": sid, "max_calls": 2, "concurrency": 1,
                  "handler": {"kind": "answers", "answers": {"W01": {"output": {"answer": "ok"}}}}}
        serve = ("runtime", "serve", sid, "--grant-file", grant, "--once")
        self.assertEqual(delegate(*serve, body=policy)["results"], 1)
        ready = caller("workflow", "show", run)
        self.assertEqual((ready["status"], ready["steps"][0]["output"]), ("ready", {"answer": "ok"}))
        self.assertFalse((grant.parent / ".agentant").exists())
        self.sql("UPDATE federated_subjects SET revoked_at=clock_timestamp() WHERE owner_id='user-b'")
        delegate(*serve, body=policy, status=3)
        self.assertEqual(self.idp.calls, ["/introspect", "/introspect"])

    def test_cli_pinning_store_replay_and_stream(self):
        edge = self.gateway()
        env = {**self.lab.env, "AGENTANT_TRUSTED_ORIGIN": edge.origin, "AGENTANT_CA_FILE": str(edge.ca),
               "HTTPS_PROXY": "http://127.0.0.1:1"}
        login = ["login", "--device", "desk", "--access-token-file", self.lab.root / "external", "--key", "login"]

        def cli(*args, status=0, settings=env):
            return self.tls_cli(settings, *args, status=status)

        lab = f"http://{HOST}:{self.lab_port}"
        cli(*login, settings={**self.lab.env, "AGENTANT_URL": edge.origin}, status=2)
        cli(*login, settings={**self.lab.env, "AGENTANT_URL": lab}, status=2)
        cli(*login, settings={**env, "AGENTANT_URL": self.idp.origin}, status=2)
        cli(*login, "--server", lab, status=2)
        cli("capabilities", settings={**env, "AGENTANT_TOKEN": self.lab.tokens["route-a"]}, status=2)
        cli("login", "--device", "desk", "--proof-file", self.lab.root / "external", status=2)
        cli("capabilities", settings={**env, "AGENTANT_CA_FILE": str(self.idp.ca)}, status=5)
        self.assertFalse(edge.calls)
        edge.redirect = self.idp.origin + "/must-not-follow"
        cli(*login, status=6)
        self.assertFalse(self.idp.calls)
        self.assertEqual(edge.calls, [LOGINS])
        edge.redirect = None
        receipt = cli(*login)
        self.assertEqual(cli(*login), receipt)
        session = cli("init", "--group", "pd-routing", "--agent", "route-a")
        self.assertEqual(session["expires_at"], receipt["expires_at"])
        path, = (self.lab.root / ".agentant").glob("*.json")
        text = path.read_text()
        self.assertNotIn(self.idp.access, text)
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(json.loads(text)["origin"], edge.origin + "/")
        profile, = json.loads(text)["profiles"]
        self.lab.tokens["owner"] = profile["login"]["token"]
        self.lab.tokens["session"] = profile["sessions"][0]["token"]
        self.request(SEND, "cache-b", message("route-a"), "wake", status=201, port=self.lab_port)
        self.assertEqual(cli("watch", "--once")["type"], "inbox.updated")
        cli("logout")
        self.request(INBOX, "session", status=401)
        self.assertEqual(self.idp.calls, ["/introspect", "/introspect"])

    def test_misconfigured_provider_fails_closed(self):
        with closing(self.open_request(LOGINS, "user-a", DEVICE, "gateway", port=self.lab_port,
                                       headers={"X-AgentAnt-Ingress": "enterprise"})) as conn:
            with conn.getresponse() as response:
                self.assertEqual(response.status, 404)

        def invalid(role="ant_proxy", **extra):
            proc = self.lab.process("ant-proxy", role, AGENTANT_BIND="127.0.0.1:0", **self.options, **extra)
            self.assertNotEqual(proc.wait(timeout=15), 0)

        invalid(AGENTANT_INGEST_ONLY="1")
        invalid(AGENTANT_MODEL_MOCK="1")
        invalid(role="lab_admin")  # Cannot bypass the identity policies.
        self.config.chmod(0o644)
        invalid()
        self.config.chmod(0o600)
        for bad in ({"max_login_seconds": 3601}, {"unknown": 1},
                    {"introspection_endpoint": "http://127.0.0.1:1/introspect"},
                    {"introspection_endpoint": "https://127.0.0.1:1/introspect"}):
            self.config.write_text(json.dumps({**self.idp.config, **bad}))
            invalid()
        self.assertFalse(self.idp.calls)
        self.assertNotIn(self.idp.config["introspection_client_secret"], (self.lab.root / "service.log").read_text())
