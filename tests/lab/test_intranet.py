"""No live credentials or external services. Disposable PG16, real proxy and optional TLS gateway."""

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

from sandbox import BIN, Lab
from test_persistent import PersistentCluster


GROUP = "mlse-team"
TEAM = "/me/team/" + GROUP


class Intranet(PersistentCluster, unittest.TestCase):
    def setUp(self):
        super().setUp()
        self.migrate("intranet")
        self.stack = self.enterContext(ExitStack())
        self.lab = Lab(self.root, self.stack)
        self.origin = "https://team.example.invalid"
        self.tls = None
        self.password = secrets.token_hex(16)
        _, self.port = self.lab.proxy(AGENTANT_DATABASE_URL=self.db_url(), AGENTANT_INTRANET_ORIGIN=self.origin)

    def call(self, path, data=None, auth=None, *, method=None, key=None, status=None, extra=None):
        method = method or ("GET" if data is None else "POST")
        headers = {"Origin": self.origin}
        if self.tls:
            conn = HTTPSConnection("localhost", self.port, context=self.tls, timeout=12)
        else:
            conn = HTTPConnection("127.0.0.1", self.port, timeout=12)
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

    def test_separate_realm_passwords_admission_and_browser_logout(self):
        self.assertEqual(self.sql("SELECT count(*) FROM people"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM login_proofs"), "0")
        self.assertEqual(self.ticket("session", "fde", ok=False), "")
        self.migrate("local", ok=False)
        self.migrate("enterprise", ok=False)
        self.migrate("intranet")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_worker','intranet_passwords','SELECT')"), "f")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_proxy','login_proofs','SELECT')"), "f")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_proxy','intranet_passwords','UPDATE')"), "f")
        for settings in ({}, {"AGENTANT_INTRANET_ORIGIN": "http://team.example.invalid"},
                         {"AGENTANT_INTRANET_ORIGIN": self.origin, "AGENTANT_SSO_CONFIG": "unavailable"}):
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
