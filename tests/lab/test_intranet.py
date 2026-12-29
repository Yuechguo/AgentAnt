"""Disposable PG16, real proxy and loopback HTTP/TLS gateways. No external traffic."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.client import HTTPConnection, HTTPSConnection
import json
import re
import secrets
import shutil
import ssl
import time
import unittest
from uuid import uuid4

from compose_smoke import get
from sandbox import BIN, Lab
from test_persistent import PersistentCluster


GROUP = "mlse-team"
TEAM = "/me/team/" + GROUP


class IntranetSite(PersistentCluster):
    def setUp(self):
        super().setUp()
        self.migrate("intranet")
        self.stack = self.enterContext(ExitStack())
        self.lab = Lab(self.root, self.stack)
        self.origin = "https://team.example.invalid"
        self.tls = None
        self.password = secrets.token_hex(16)
        self.port = self.new_proxy()

    def new_proxy(self):
        _, port = self.lab.proxy(AGENTANT_DATABASE_URL=self.db_url(), AGENTANT_INTRANET_ORIGIN=self.origin,
                                 AGENTANT_GROUP_KEY_JOIN="1" if self.group_key else "0")
        return port

    def call(self, path, data=None, auth=None, *, method=None, key=None, status=None, extra=None, port=None):
        method = method or ("GET" if data is None else "POST")
        headers = {"Origin": self.origin}
        if self.tls:
            conn = HTTPSConnection("localhost", port or self.port, context=self.tls, timeout=12)
        else:
            conn = HTTPConnection("127.0.0.1", port or self.port, timeout=12)
            if self.origin.startswith("https://"):  # Direct proxy tests simulate the TLS terminator.
                headers["X-AgentAnt-Ingress"] = "intranet"
        if auth:
            headers["Authorization"] = "Bearer " + auth["token"]
        if data is not None:
            headers["Content-Type"] = "application/json"
        if method != "GET":
            headers["Idempotency-Key"] = key if key is not None else uuid4().hex
        headers.update(extra or {})
        with closing(conn):
            conn.request(method, "/ant/v1" + path, None if data is None else json.dumps(data), headers)
            with conn.getresponse() as res:
                raw = res.read()
                expected = status or (201 if method == "POST" else 200)
                if res.status == 503:
                    codes = re.findall(r"SQLSTATE [A-Z0-9]{5}|reason=[a-z_]+",
                                       (self.root / "service.log").read_text())
                    self.fail(f"{path}: unexpected 503, last service codes: {codes[-4:]}")
                if isinstance(expected, tuple):
                    self.assertIn(res.status, expected, path)
                else:
                    self.assertEqual(res.status, expected, path)
                if res.status == 404 and not raw:
                    return None  # ingress rejection, before reaching the application
                self.assertEqual(res.getheader("Cache-Control"), "no-store")
                self.assertIsNotNone(res.getheader("X-Request-Id"))
                doc = json.loads(raw)
                if res.status >= 400:
                    self.assertEqual(set(doc), {"code", "request_id", "retryable", "safe_message"})
                return doc

    def account(self, owner="alice", *, register=True, password=None, **kwargs):
        return self.call("/access/register" if register else "/access/login",
                         {"owner_id": owner, "device_id": "browser", "password": password or self.password},
                         **kwargs)

    def start_device(self, agent="alpha", **kwargs):
        return self.call("/access/devices", {"device_id": "desk", "agent_id": agent, "group_id": GROUP}, **kwargs)

    def preview(self, owner, ticket, expected):
        info = self.call("/access/review", {"user_code": ticket["user_code"]}, owner, status=200)
        self.assertEqual(info["action"], expected)
        self.assertEqual(info["group_id"], GROUP)
        return info

    def decide(self, owner, ticket, action, *, approve=True, ttl=3600, **kwargs):
        return self.call("/access/decide", {"user_code": ticket["user_code"], "action": action,
                                             "approve": approve, "ttl_seconds": ttl}, owner, **kwargs)

    def redeem(self, ticket, status=200):
        return self.call("/access/poll", {"device_code": ticket["device_code"]}, status=status)

    def enroll(self, owner, agent, action="bind"):
        ticket = self.start_device(agent)
        self.preview(owner, ticket, action)
        self.assertEqual(self.decide(owner, ticket, action), {"status": "approved"})
        return self.redeem(ticket)

    def tls_gateway(self, stack):
        ca, key = self.root / "ca.pem", self.root / "ca.key"
        csr = self.root / "server.csr"
        ec = ("-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes")
        self.program("openssl", "req", *ec, "-x509", "-days", "1", "-subj", "/CN=Disposable CA",
                     "-addext", "basicConstraints=critical,CA:TRUE", "-keyout", key, "-out", ca)
        ca.chmod(0o644)  # The CLI rejects a group-writable trust anchor even with umask 0002.
        self.program("openssl", "req", *ec, "-new", "-subj", "/CN=localhost",
                     "-addext", "subjectAltName=DNS:localhost", "-addext", "extendedKeyUsage=serverAuth",
                     "-keyout", self.root / "server.key", "-out", csr)
        self.program("openssl", "x509", "-req", "-in", csr, "-CA", ca, "-CAkey", key,
                     "-CAcreateserial", "-copy_extensions", "copy", "-days", "1",
                     "-out", self.root / "fullchain.pem")
        self.port = self.services(stack, intranet="https")
        self.origin = f"https://localhost:{self.port}"
        self.tls = ssl.create_default_context(cafile=ca)
        return {"AGENTANT_TRUSTED_ORIGIN": self.origin, "AGENTANT_CA_FILE": str(ca)}


class Intranet(IntranetSite, unittest.TestCase):
    def test_separate_realm_passwords_admission_and_browser_logout(self):
        self.assertNotIn("group_key_join", self.call("/capabilities")["features"])
        self.call("/access/groups", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM people"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM login_proofs"), "0")
        self.assertEqual(self.ticket("session", "fde", ok=False), "")
        self.migrate("local", ok=False)
        self.migrate("enterprise", ok=False)
        self.migrate("intranet")
        self.check_listener_grants(intranet=True)
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_worker','intranet_passwords','SELECT')"), "f")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_proxy','login_proofs','SELECT')"), "f")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_proxy','intranet_passwords','UPDATE')"), "f")
        http = {"AGENTANT_INTRANET_HTTP_ORIGIN": "http://10.1.2.3:8787"}
        for settings in ({}, {"AGENTANT_INTRANET_ORIGIN": "http://team.example.invalid"},
                         {"AGENTANT_INTRANET_ORIGIN": self.origin, "AGENTANT_SSO_CONFIG": "unavailable"},
                         {"AGENTANT_INTRANET_HTTP_ORIGIN": "http://0.0.0.0:8787"},
                         {"AGENTANT_INTRANET_HTTP_ORIGIN": "http://203.0.113.2:8787"},
                         {**http, "AGENTANT_INTRANET_ORIGIN": self.origin},
                         {**http, "AGENTANT_SSO_CONFIG": "unavailable"}):
            self.program(BIN / "ant-proxy", AGENTANT_DATABASE_URL=self.db_url(),
                         AGENTANT_BIND="127.0.0.1:0", ok=False, **settings)
        self.assertEqual(self.call("/access/config"), {"mode": "intranet", "origin": self.origin})
        self.assertIsNone(self.call("/access/config", status=404, extra={"Origin": "https://other.example.invalid"}))
        self.assertIsNone(self.call("/access/config", status=404, extra={"X-AgentAnt-Ingress": "tls"}))
        with closing(HTTPConnection("127.0.0.1", self.port, timeout=3)) as conn:
            conn.request("GET", "/ant/v1/access/config")
            self.assertEqual(conn.getresponse().status, 404)
        self.account(password="short", status=400)
        self.account(owner="Bad/Name", status=400)
        self.account(key="", status=400)
        self.account(extra={"Authorization": "Bearer " + secrets.token_hex(32)}, status=401)
        a = self.account()
        self.assertEqual((a["owner_id"], a["workspace_id"]), ("alice", "intranet"))
        self.assertLessEqual(a["expires_at"], int(time.time())+3600)
        self.account(password=secrets.token_hex(20), status=409)
        self.account(password=secrets.token_hex(20), register=False, status=401)
        self.account(owner="missing", register=False, status=401)
        self.call("/logins", {"device_id": "lab"}, a, status=401)
        self.call("/logins/" + a["login_id"], auth=a, method="DELETE")
        self.call("/me/agents", auth=a, status=401)
        again = self.account(register=False, key="login-01")
        self.assertTrue(again["token"] != a["token"])
        self.account(register=False, key="login-01", status=409)
        self.account(owner="bob")
        self.assertEqual(self.sql("SELECT count(DISTINCT password_phc) FROM intranet_passwords "
                                  "WHERE password_phc LIKE '$argon2id$v=19$%'"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM owner_logins"), "3")
        self.sql("UPDATE intranet_admission SET attempts=10")
        self.account(register=False, status=429)
        self.sql("UPDATE intranet_admission SET started_at=now()-interval '2 minutes'")
        self.account(register=False)
        audit = self.sql("SELECT result FROM identity_events")
        for value in (self.password, a["token"], again["token"], "password_phc"):
            self.assertFalse(value in audit or value in (self.root / "service.log").read_text())

    def test_confirm_once_single_agent_scope_and_independent_revocation(self):
        owner = self.account()
        other = self.account("bob")
        ticket = self.start_device(key="begin-1")
        self.start_device(key="begin-1", status=409)
        self.assertEqual(self.redeem(ticket), {"status": "pending"})
        self.decide(owner, ticket, "create", status=403)
        self.preview(owner, ticket, "create")
        self.decide(owner, ticket, "create", status=409)
        self.call("/access/review", {"user_code": ticket["user_code"]}, other, status=404)
        self.call("/groups", {"group_id": GROUP}, owner)
        self.decide(owner, ticket, "bind", status=409)  # stale preview
        self.assertFalse(self.preview(owner, ticket, "bind")["registered"])
        self.decide(owner, ticket, "bind", ttl=604801, status=400)
        self.decide(owner, ticket, "connect", status=409)
        self.assertEqual(self.call("/me/agents", auth=owner), {"agents": []})
        self.assertEqual(self.decide(owner, ticket, "bind", ttl=604800), {"status": "approved"})
        self.decide(owner, ticket, "bind", status=404)
        with ThreadPoolExecutor(2) as pool:
            replies = list(pool.map(lambda _: self.redeem(ticket, (200, 410)), range(2)))
        session, = [row for row in replies if row.get("status") == "ready"]
        self.assertEqual(self.sql("SELECT count(*) FROM sessions"), "1")
        self.assertGreater(session["expires_at"], int(time.time())+6*86400)
        self.assertNotEqual(session["login_id"], owner["login_id"])
        self.assertEqual(self.call("/me/groups", auth=session), {"groups": [
            {"group_id": GROUP, "agent_id": "alpha", "membership_epoch": 1}]})
        self.call("/groups", {"group_id": "forbidden"}, session, status=401)
        self.call("/me/devices", auth=session, status=401)
        self.call("/access/disconnect", {}, owner, status=401)
        self.call("/me/agents", auth={"token": ticket["device_code"]}, status=401)
        self.call("/sessions/" + session["session_id"], auth=other, method="DELETE", status=404)
        self.assertEqual(self.call("/me/devices", auth=other), {"devices": []})
        self.call("/logins/" + owner["login_id"], auth=owner, method="DELETE")
        self.call("/me/groups", auth=session)
        owner = self.account(register=False)
        active, = self.call("/me/devices", auth=owner)["devices"]
        self.assertEqual(active["session_id"], session["session_id"])
        self.call("/sessions/" + active["session_id"], auth=owner, method="DELETE")
        self.call("/me/groups", auth=session, status=401)
        self.redeem(ticket, 410)
        second = self.enroll(owner, "alpha", "connect")
        self.call("/access/disconnect", {}, second, status=200)
        self.call("/me/groups", auth=second, status=401)
        self.assertEqual(self.call("/me/devices", auth=owner), {"devices": []})
        rejected = self.start_device("not-granted")
        self.preview(owner, rejected, "bind")
        self.decide(owner, rejected, "bind", approve=False)
        self.assertEqual(self.redeem(rejected), {"status": "denied"})
        self.assertEqual(self.sql("SELECT count(*) FROM agents"), "1")
        stale = self.start_device("too-late")
        self.sql("UPDATE intranet_devices SET expires_at=now() WHERE state='pending'")
        self.redeem(stale, 410)
        self.call("/access/review", {"user_code": stale["user_code"]}, owner, status=404)
        audit = self.sql("SELECT result FROM identity_events")
        for value in (ticket["user_code"], ticket["device_code"], session["token"]):
            self.assertFalse(value in audit or value in (self.root / "service.log").read_text())

    def test_application_approval_is_bound_to_agent_and_epoch(self):
        owner, member = self.account(), self.account("bob")
        self.call("/groups", {"group_id": GROUP}, owner)
        self.call(TEAM + "/leave", {}, owner, status=403)
        for approve in (False, True):
            ticket = self.start_device("beta")
            self.preview(member, ticket, "request")
            self.assertEqual(self.decide(member, ticket, "request"), {"status": "waiting_for_group"})
            self.assertEqual(self.redeem(ticket), {"status": "waiting_for_group"})
            self.assertEqual(self.call("/me/groups", auth=member)["memberships"], [])
            self.call(TEAM, auth=member, status=404)
            req, = self.call(TEAM, auth=owner)["requests"]
            self.assertEqual((req["agent_id"], req["owner_id"]), ("beta", "bob"))
            same = self.call(TEAM + "/apply", {"agent_id": "beta"}, member)
            self.assertEqual(same["request_id"], req["request_id"])
            review = {"request_id": req["request_id"], "approve": approve}
            self.call(TEAM + "/review", review, member, status=404)
            key = uuid4().hex
            done = self.call(TEAM + "/review", review, owner, key=key)
            self.assertEqual(done["status"], "joined" if approve else "denied")
            self.assertEqual(done, self.call(TEAM + "/review", review, owner, key=key))
            self.assertEqual(self.call(TEAM, auth=owner)["requests"], [])
            if not approve:
                self.assertEqual(self.redeem(ticket), {"status": "denied"})
        # Removing and readmitting before the first redemption must not
        # confer the newer binding on the old device.
        self.call("/groups/" + GROUP + "/members/bob", auth=owner, method="DELETE")
        self.call("/groups/" + GROUP + "/invitations", {"user_id": "bob"}, owner)
        session = self.enroll(member, "beta", "accept")
        self.assertEqual(session["membership_epoch"], 2)
        self.assertEqual(self.redeem(ticket), {"status": "denied"})
        self.call(TEAM, auth=member, status=403)
        self.call(TEAM + "/leave", {}, member)
        self.call("/me/groups", auth=session, status=401)
        self.assertEqual(self.call(TEAM, auth=owner)["members"], [
            {"owner_id": "alice", "role": "owner", "agents": []}])

    @unittest.skipUnless(shutil.which("nginx"), "real intranet HTTP gateway requires nginx")
    def test_http_gateway_checks_private_host_port_and_origin(self):
        # Use a private authority, but keep both ends of the socket on loopback.
        ip = "10.9.8.7"
        self.port = self.services(self.stack, intranet="http", http_ip=ip)
        host = f"{ip}:{self.port}"
        self.origin = f"http://{host}"
        config = {"mode": "intranet", "origin": self.origin}
        self.assertEqual(self.call("/access/config", extra={"Host": host, "X-AgentAnt-Ingress": "tls"}), config)
        other_port = 8787 if self.port != 8787 else 8788
        for extra in ({"Host": ip}, {"Host": f"{ip}:{other_port}"}, {"Host": f"10.9.8.6:{self.port}"},
                      {"Origin": "null"}, {"Origin": f"https://{host}"}, {"Origin": "http://other.invalid"}):
            self.assertIsNone(self.call("/access/config", status=404, extra={"Host": host, **extra}))
        owner = self.account(extra={"Host": host})
        self.call("/groups", {"group_id": GROUP}, owner, extra={"Host": host})
        self.assertEqual(self.call("/me/groups", auth=owner, extra={"Host": host})["memberships"],
                         [{"group_id": GROUP, "role": "owner"}])
        # A CLI doesn't send Origin. Even static assets require the right authority.
        self.assertEqual(get(self.port, "/console/", 404), b"")
        with closing(HTTPConnection("127.0.0.1", self.port, timeout=10)) as conn:
            conn.request("GET", "/ant/v1/access/config", headers={"Host": host})
            with conn.getresponse() as reply:
                self.assertEqual(reply.status, 200)
                self.assertEqual(json.loads(reply.read()), config)

    @unittest.skipUnless(shutil.which("nginx"), "real intranet gateways require nginx")
    def test_two_cli_devices_over_http_then_reconnect_over_tls_with_same_data(self):
        def cli(agent, *args, body="", ok=True):
            home = self.root / agent
            home.mkdir(mode=0o700, exist_ok=True)
            output = self.program(BIN / "agentant", *args, HOME=str(home), body=body, ok=ok, **settings)
            return json.loads(output) if ok else None

        def authorize(owner, agent, action):
            ticket = cli(agent, "onboard", "--agent", agent, "--group", GROUP, "--start-only")
            self.assertEqual((ticket["status"], ticket["verification_uri"]), ("pending", self.origin + "/console/"))
            self.preview(owner, ticket, action)
            decision = self.decide(owner, ticket, action)
            if action == "request":
                self.assertEqual(decision["status"], "waiting_for_group")
                request, = self.call(TEAM, auth=alice)["requests"]
                self.assertEqual(request["agent_id"], agent)
                self.call(TEAM + "/review", {"request_id": request["request_id"], "approve": True}, alice)
            else:
                self.assertEqual(decision["status"], "approved")
            device = cli(agent, "onboard", "--resume", ticket["user_code"])
            self.assertNotIn("token", device)
            self.assertEqual((device["status"], device["agent_id"], device["group_id"]), ("ready", agent, GROUP))
            sid = device["session_id"]
            self.assertEqual(cli(agent, "--session", sid, "doctor")["subscription"], "connected")
            return sid

        with ExitStack() as http:
            self.port = self.services(http, intranet="http")
            self.origin = f"http://127.0.0.1:{self.port}"
            settings = {"AGENTANT_INTRANET_HTTP_ORIGIN": self.origin}
            self.assertEqual(self.call("/access/config"), {"mode": "intranet", "origin": self.origin})
            get(self.port, "/", 307)
            for path in ("/console/", "/console/install/", "/console/install/release.json"):
                self.assertTrue(get(self.port, path))
            for path in ("/readyz", "/healthz", "/ingest/v1/", "/model/v1/", "/ant/v1/groups/g/models"):
                get(self.port, path, 404)
            alice, bob = self.account(), self.account("bob")
            self.call("/groups", {"group_id": GROUP}, alice)
            a = authorize(alice, "alpha", "bind")
            b = authorize(bob, "beta", "request")
            # The loopback sandbox cannot pick up a device from the HTTP intranet store.
            self.program(BIN / "agentant", "--session", a, "whoami", HOME=str(self.root / "alpha"),
                         AGENTANT_URL=self.origin, ok=False)
            sent = cli("alpha", "--session", a, "ask", "beta", "--input", "-", "--key", "ping-01", body="ping")
            delivery, = cli("beta", "--session", b, "pending")["deliveries"]
            self.assertEqual(delivery["message_id"], sent["message_id"])
            policy = {"session_id": b, "from_agent_id": "alpha",
                      "request": "ping", "answer": "pong", "max_replies_per_hour": 3}
            self.call("/me/listeners", policy, alice, status=409)  # Group owner cannot grant for Bob.
            self.call("/me/listeners", {**policy, "from_agent_id": "beta"}, bob, status=409)
            rule = self.call("/me/listeners", policy, bob)
            self.call("/me/listeners", {**policy, "answer": "other"}, bob, status=409)
            self.assertEqual(cli("beta", "--session", b, "online", "--approved", "--once")["answered"], 1)
            answer, = cli("alpha", "--session", a, "pending")["deliveries"]
            self.assertEqual((answer["body"], answer["reply_to"], answer["thread_id"]),
                             ("pong", sent["message_id"], sent["thread_id"]))
            # The Console uses its own session. Neither a group owner token
            # nor the CLI's device checkpoint is a history credential.
            threads = f"/groups/{GROUP}/threads"
            self.call(threads, auth=alice, status=401)
            browser = self.call("/sessions", {"group_id": GROUP, "agent_id": "alpha", "device_id": "browser"}, alice)
            chat, = self.call(threads, auth=browser)["threads"]
            self.assertEqual((chat["thread_id"], chat["message_count"], chat["latest"]["preview"]),
                             (sent["thread_id"], 2, "pong"))
            history = threads + "/" + chat["thread_id"] + "/messages?order=desc"
            self.assertEqual([(m["from_agent_id"], m["body"]) for m in self.call(history, auth=browser)["messages"]],
                             [("beta", "pong"), ("alpha", "ping")])
            self.call("/sessions/" + browser["session_id"], {}, alice, method="DELETE")
            self.call(threads, auth=browser, status=401)
            self.assertEqual(cli("alpha", "--session", a, "pending")["deliveries"], [answer])
            self.call("/me/listeners/" + rule["approval_id"], auth=alice, method="DELETE", status=404)
            self.call("/me/listeners/" + rule["approval_id"], auth=bob, method="DELETE")
            cli("beta", "--session", b, "online", "--approved", "--once", ok=False)
            self.assertEqual(cli("beta", "--session", b, "logout")["status"], "disconnected")
            self.call("/me/listeners", policy, bob, status=409)

        # Reuse the database, not the CLI credentials. Reauthorize the same binding on TLS.
        self.migrate("intranet")
        settings = self.tls_gateway(self.stack)
        self.assertEqual(self.call("/access/config"), {"mode": "intranet", "origin": self.origin})
        alice = self.account(register=False)
        self.assertEqual(len(self.call(TEAM, auth=alice)["members"]), 2)
        cli("alpha", "--session", a, "whoami", ok=False)
        new = authorize(alice, "alpha", "connect")
        self.assertNotEqual(new, a)
        self.assertEqual(cli("alpha", "--session", new, "pending")["deliveries"], [answer])
