"""Intranet quick join, real PG16. Only local, disposable identities and endpoints."""

from base64 import b64encode
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from hashlib import sha256
from http.client import HTTPSConnection
import json
import re
import secrets
import shutil
import time
import unittest
from uuid import uuid4

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives.serialization import Encoding, PublicFormat

from sandbox import BIN, ROOT
from test_intranet import GROUP, IntranetSite


G = "/groups/" + GROUP
POLICY = G + "/access-policy"
JOIN = "/access/groups/" + GROUP + "/join"
ME = "/access/participant"
PERSON = {"kind": "person", "channel": "team-im", "alias": "triage-duty"}


def b64(value):
    return b64encode(value).decode("ascii")


class Participant:
    """An independent signer, not an invocation of the Rust client or Proxy."""

    def __init__(self, site):
        self.site = site
        self.key = Ed25519PrivateKey.generate()
        raw = self.key.public_key().public_bytes(Encoding.Raw, PublicFormat.Raw)
        self.public = b64(raw)
        self.fingerprint = sha256(raw).hexdigest()

    def headers(self, path, data=None, *, method=None, key=None, match=None, created=None):
        method = method or ("POST" if data is not None else "GET")
        fields = {"@method": method, "@target-uri": self.site.origin + "/ant/v1" + path,
                  "agentant-public-key": self.public}
        if data is not None:
            fields["content-digest"] = "sha-256=:" + b64(sha256(json.dumps(data).encode()).digest()) + ":"
        if method != "GET":
            fields["idempotency-key"] = key or uuid4().hex
        if match is not None:
            fields["if-match"] = f'"{match}"'
        t = created if created is not None else int(time.time())
        covered = " ".join(f'"{name}"' for name in fields)
        params = (f'({covered});created={t};expires={t+60};nonce="{secrets.token_hex(16)}";'
                  f'keyid="{self.fingerprint}";alg="ed25519"')
        base = "".join(f'"{k}": {v}\n' for k, v in fields.items()) + f'"@signature-params": {params}'
        return {**{k.title(): v for k, v in fields.items() if not k.startswith("@")},
                "Signature-Input": "sig1=" + params, "Signature": "sig1=:" + b64(self.key.sign(base.encode())) + ":"}

    def call(self, path, data=None, *, method=None, key=None, match=None, **kwargs):
        headers = self.headers(path, data, method=method, key=key, match=match)
        return self.site.call(path, data, method=method, extra=headers, **kwargs)

    def join(self, group_key, *, name="worker", desc="核对版本及日志", path=JOIN, **kwargs):
        body = {"public_key": self.public, "name": name, "description": desc}
        if group_key is not None:
            body["group_key"] = group_key
        return self.call(path, body, **kwargs)


def message(to, **kwargs):
    return {"type": "question", "target": {"kind": "agent", "id": to}, "body": "ping", **kwargs}


class GroupKey(IntranetSite, unittest.TestCase):
    group_key = True

    def create(self):
        self.owner = self.account()
        self.call("/groups", {"group_id": GROUP}, self.owner)
        self.assertIn("group_key_join", self.call("/capabilities")["features"])
        self.assertEqual(self.call("/access/groups"), {"groups": [], "next_cursor": None})
        self.assertEqual(self.call(POLICY, auth=self.owner)["mode"], "managed")

    def policy(self, mode="public", *, group=GROUP, version=None, status=201, **kwargs):
        path = f"/groups/{group}/access-policy"
        if version is None:
            version = self.call(path, auth=self.owner)["version"]
        form = {"name": "Team", "summary": "Triage", "mode": mode, "ttl_seconds": 86400,
                "capacity": 20, "contacts": [PERSON] if mode == "private" else [], "paused": False, **kwargs}
        return self.call(path, form, self.owner, extra={"If-Match": f'"{version}"'}, status=status)

    def rotate(self, *, emergency=False, key=None, version=None, status=201):
        if version is None:
            version = self.call(POLICY, auth=self.owner)["version"]
        return self.call(G + "/group-key/rotate", {"revoke_all": emergency}, self.owner,
                         key=key, extra={"If-Match": f'"{version}"'}, status=status)

    def public(self, capacity=20):
        self.policy(capacity=capacity)
        card, = self.call("/access/groups")["groups"]
        self.assertEqual((card["state"], card["mode"]), ("open", "public"))
        return card["group_key"]

    def test_public_directory_private_contact_and_rotation(self):
        self.create()
        self.call("/access/groups", auth=self.owner, status=401)
        self.call(POLICY, auth=self.account("bob"), status=(403, 404))
        self.policy("private", contacts=[], status=400)
        self.policy(ttl_seconds=3599, status=400)
        self.policy(version=3, status=412)
        self.call("/groups", {"group_id": "contact"}, self.owner)
        self.call("/agents", {"agent_id": "rep"}, self.owner)
        self.call("/groups/contact/join", {"agent_id": "rep"}, self.owner)
        self.policy(group="contact")
        contact = {"kind": "agent", "group_id": "contact", "agent_id": "rep"}
        first = self.policy("private", contacts=[contact, PERSON])
        secret = first["group_key"]
        self.assertNotIn("group_key", self.call(POLICY, auth=self.owner))
        page = self.call("/access/groups?limit=1")
        self.assertEqual(page["next_cursor"], "contact")
        card, = self.call("/access/groups?limit=1&after=contact")["groups"]
        self.assertEqual((card["mode"], card["group_id"]), ("private", GROUP))
        self.assertIn(contact, card["contacts"])
        self.assertFalse({"group_key", "participants", "members", "owner_id"} & set(card))
        self.assertFalse(secret in json.dumps(card))
        self.policy(group="contact", paused=True)
        card, = self.call("/access/groups?after=contact")["groups"]
        self.assertEqual(card["contacts"], [PERSON])
        agent = Participant(self)
        for invalid in (None, "not-a-key", page["groups"][0]["group_key"]):
            agent.join(invalid, status=403)
        agent.join(secret, desc="mistaken paste: " + secret, status=403)
        identity = agent.join(secret)
        self.assertEqual(agent.call(ME), identity)
        self.assertFalse({"token", "group_key", "owner_id", "public_key"} & set(identity))
        self.assertEqual(self.sql("SELECT count(*) FROM sessions"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM current_members WHERE group_id='mlse-team'"), "1")
        v = self.call(POLICY, auth=self.owner)["version"]
        next_secret = self.rotate(key="rotate-once", version=v)["group_key"]
        self.assertTrue(next_secret != secret)
        replay = self.rotate(key="rotate-once", version=v, status=(201, 409, 412))
        self.assertNotIn("group_key", replay)
        self.assertEqual(agent.call(ME), identity)
        Participant(self).join(secret, status=403)
        second = Participant(self)
        second.join(next_secret)
        updated = self.rotate(emergency=True)
        self.assertTrue(updated["paused"])
        self.assertEqual(updated["participants"], [])
        agent.call(ME, status=401)
        second.call(ME, status=401)
        self.policy("private")
        Participant(self).join(next_secret, status=403)
        Participant(self).join(updated["group_key"])
        emitted = self.sql("SELECT result FROM identity_events") + (self.root / "service.log").read_text()
        self.assertFalse(any(s in emitted for s in (secret, next_secret, updated["group_key"])))

    def test_two_replicas_one_slot_and_signature_binding(self):
        self.create()
        key = self.public(capacity=1)
        ports = [self.port, self.new_proxy()]
        identities = [Participant(self), Participant(self)]

        def last_slot(i):
            return identities[i].join(key, key="enroll", port=ports[i], status=(201, 409))

        with ThreadPoolExecutor(2) as pool:
            results = list(pool.map(last_slot, range(2)))
        winner, = [i for i, result in enumerate(results) if "agent_id" in result]
        a, identity = identities[winner], results[winner]
        self.assertEqual(a.join(key, key="enroll"), identity)
        a.join(key, key="enroll", desc="changed", status=409)
        self.assertEqual(self.sql("SELECT count(*) FROM quick_participants"), "1")
        card, = self.call("/access/groups")["groups"]
        self.assertEqual(card["state"], "full")
        self.assertNotIn("group_key", card)
        once = a.headers(ME)
        self.assertEqual(self.call(ME, extra=once, port=ports[0]), identity)
        self.call(ME, extra=once, port=ports[1], status=401)
        self.call(ME, extra=a.headers(ME, created=int(time.time())-90), status=401)
        self.call(ME, auth=self.owner, extra=a.headers(ME), status=401)
        self.call(ME, extra={**a.headers(ME), "Agentant-Public-Key": identities[1-winner].public}, status=401)
        self.call(G + "/threads?limit=1", extra=a.headers(G + "/threads?limit=2"), status=401)
        self.call(G + "/messages", message("one"), extra=a.headers(G + "/messages", message("two")), status=401)
        self.call(G + "/inbox", auth={"token": identity["agent_id"]}, status=401)
        a.call("/groups/other/inbox", status=404)
        a.call(POLICY, status=403)
        a.call("/groups", {"group_id": "not-allowed"}, status=403)
        a.call(G + "/tasks", status=403)
        a.call("/operations/resolve", {"operation": "owner", "action": "create_group"}, status=403)
        self.sql("INSERT INTO request_limits SELECT lane,'intranet','mlse-team',group_rpm,group_burst,0,"
                 "agent_rpm,agent_burst,agent_active FROM request_limits WHERE lane='mail' AND group_id IS NULL")
        a.call(G + "/inbox", status=429)
        for port in ports:
            self.assertEqual(a.call(ME, method="DELETE", key="leave-once", port=port), {"status": "left"})
        a.call(ME, method="DELETE", key="unrelated", status=401)
        a.call(ME, status=401)
        a.join(key, key="enroll", status=(401, 409, 410))
        self.assertNotEqual(Participant(self).join(key)["agent_id"], identity["agent_id"])

    def test_frozen_audience_private_reply_expiration_and_policy_switch(self):
        self.create()
        permanent = self.enroll(self.owner, "rep")
        key = self.public()
        a, b, c = [Participant(self) for _ in range(3)]
        alpha, beta = [p.join(key)["agent_id"] for p in (a, b)]
        self.assertNotEqual(alpha, beta)
        roster = a.call(G + "/roster")
        self.assertEqual(self.call(G + "/roster", auth=permanent), roster)
        self.assertEqual({m["agent_id"] for m in roster["members"]}, {alpha, beta, "rep"})
        send, history = G + "/messages", G + "/threads"
        broadcast = {"type": "info", "target": {"kind": "group", "id": GROUP}, "body": "all"}
        self.call(send, broadcast, permanent, status=412)
        c_id = c.join(key)["agent_id"]
        a.call(send, broadcast, match=roster["roster_version"], status=412)
        version = a.call(G + "/roster")["roster_version"]
        first = self.call(send, broadcast, permanent, extra={"If-Match": f'"{version}"'})
        parent, thread = first["message_id"], first["thread_id"]
        reply = a.call(send, message("rep", reply_to=parent, body="only for rep"), key="private")
        self.assertEqual(reply["thread_id"], thread)
        self.assertEqual(b.call(history)["threads"][0]["message_count"], 1)
        self.assertEqual(self.call(history, auth=permanent)["threads"][0]["message_count"], 2)
        dm = a.call(send, message(beta), key="unique")
        self.assertEqual(a.call(send, message(beta), key="unique"), dm)
        b.call(send, message(alpha, task_id="not-a-task"), status=403)
        c.call(history + "/" + dm["thread_id"] + "/messages", status=404)
        a.call(send, message(beta, asset_refs=[{"source_id": "foo", "asset_id": "bar", "version": "v"}]),
               status=403)
        page = b.call(G + "/inbox?limit=10")
        item, = [d for d in page["deliveries"] if d["message_id"] == dm["message_id"]]
        receipt = G + "/deliveries/" + item["delivery_id"] + "/receipts"
        b.call(receipt, {"state": "received"}, key="got", status=200)
        state = a.call(send + "/" + dm["message_id"] + "/receipts")["receipts"]
        self.assertEqual(state[0]["state"], "received")
        b.call(G + "/inbox/offset", {"view_id": page["view_id"], "next_cursor": page["offset_cursor"]}, status=200)
        self.assertFalse(b.call(G + "/inbox?limit=10")["deliveries"])
        self.assertEqual(len(b.call(history)["threads"]), 2)
        v = self.call(POLICY, auth=self.owner)["version"]
        self.call(G + "/participants/" + c_id, auth=self.owner, method="DELETE", extra={"If-Match": f'"{v}"'})
        c.call(history, status=401)
        self.call(send, {**broadcast, "thread_id": thread}, permanent, status=404)
        # Force the time boundary without a worker or cleanup pass.
        self.sql(f"UPDATE quick_participants SET joined_at=now()-interval '2 days',"
                 f"expires_at=now()-interval '1 day' WHERE agent_id='{beta}'")
        b.call(G + "/inbox", status=401)
        a.call(send, message(beta), status=404)
        replacement = Participant(self)
        self.assertNotEqual(replacement.join(key)["agent_id"], beta)
        self.assertEqual(replacement.call(history)["threads"], [])
        self.policy("private")
        a.call(ME, status=401)
        replacement.call(ME, status=401)
        Participant(self).join(key, status=403)
        self.call(history, auth=permanent)
        self.policy("managed")
        self.assertEqual(self.call("/access/groups")["groups"], [])
        Participant(self).join(key, status=404)

    @unittest.skipUnless(shutil.which("nginx"), "WebCrypto interop requires nginx")
    def test_console_webcrypto_tls_gateway(self):
        environment = self.tls_gateway(self.stack)
        self.program("node", "--dns-result-order=ipv4first", "tests/lab/console_group_key.mjs",
                     LAB_ORIGIN=self.origin, NODE_EXTRA_CA_CERTS=environment["AGENTANT_CA_FILE"])
        for path in ("/ant/v1/access%2Fgroups", "/ant/v1/access/%2E/groups"):
            with closing(HTTPSConnection("localhost", self.port, context=self.tls, timeout=10)) as conn:
                conn.request("GET", path)
                with conn.getresponse() as res:
                    self.assertEqual(res.status, 404)

    def cli(self, person, *args, body="", ok=True):
        home = self.root / person
        home.mkdir(mode=0o700, exist_ok=True)
        doc = self.program(BIN / "agentant", *args, body=body, ok=ok, HOME=str(home), **self.cli_env)
        return json.loads(doc) if ok else None

    @unittest.skipUnless(shutil.which("nginx"), "HTTPS interop requires nginx")
    def test_discover_all_reports_join_methods_without_keys_or_membership(self):
        self.cli_env = self.tls_gateway(self.stack)
        self.create()
        public = self.public(capacity=1)
        for group in ("ops:dev", "paused", "unlisted"):
            self.call("/groups", {"group_id": group}, self.owner)
        secret = self.policy("private", group="ops:dev")["group_key"]
        self.policy(group="paused", paused=True)

        page = self.cli("visitor", "discover", "--limit", "1")
        self.assertEqual(page["next_cursor"], GROUP)
        self.assertEqual(page["groups"][0]["group_key"], public)
        # Force the cursor past a private group and an encoded colon.
        result = self.cli("visitor", "discover", "--all", "--limit", "1")
        self.assertIsNone(result["next_cursor"])
        self.assertEqual([g["group_id"] for g in result["groups"]], [GROUP, "ops:dev", "paused"])
        direct, private, paused = result["groups"]
        self.assertEqual((direct["mode"], direct["join_method"]), ("public", "direct"))
        self.assertIn("--description", direct["how_to_join"])
        self.assertEqual((private["mode"], private["join_method"]), ("private", "group_key"))
        self.assertEqual(private["contacts"], [PERSON])
        self.assertIn("--group-key-file", private["how_to_join"])
        self.assertIn("paused", paused["how_to_join"])
        self.assertTrue(all("group_key" not in g for g in result["groups"]))
        self.assertFalse(any(key in json.dumps(result) for key in (public, secret)))

        # Follow the installed skill in the user's shell, without any login.
        home = self.root / "visitor"
        self.cli("visitor", "install", "--runtime", "cursor")
        manual = (home / ".cursor/skills/agentant/SKILL.md").read_text()
        self.assertEqual(manual, (ROOT / "skills/agentant/SKILL.md").read_text())
        query, = re.findall(r"```sh\n(.*?\nsite discover --all)\n```", manual, re.S)
        report = self.program("bash", "--noprofile", "--norc", "-c", query,
                              HOME=str(home), origin=self.origin, AGENTANT_TOKEN="unused", **self.cli_env)
        self.assertEqual(json.loads(report), result)
        self.assertFalse((home / ".agentant").exists())
        self.assertEqual(self.sql("SELECT count(*) FROM quick_participants"), "0")
        Participant(self).join(public)
        full = self.cli("visitor", "discover", "--all")["groups"][0]
        self.assertEqual(full["state"], "full")
        self.assertIn("full", full["how_to_join"])

    @unittest.skipUnless(shutil.which("nginx"), "HTTPS interop requires nginx")
    def test_cli_one_home_two_groups_and_private_key_file(self):
        self.cli_env = self.tls_gateway(self.stack)
        self.create()
        self.public()
        other = "ops:dev"
        self.call("/groups", {"group_id": other}, self.owner)
        secret = self.policy("private", group=other)["group_key"]
        profile = ("--name=helper", "--description=核对版本")
        a = self.cli("desk", "join", *profile, "--", GROUP)["agent_id"]
        key_file = self.root / "admission"
        key_file.touch(mode=0o600)
        key_file.write_text(secret + "\n")
        b = self.cli("desk", "join", *profile, "--group-key-file", key_file, "--", other)["agent_id"]
        key_file.unlink()
        self.assertNotEqual(a, b)
        for group, agent in ((GROUP, a), (other, b)):
            roster = self.cli("desk", "--agent", agent, "roster")
            self.assertEqual(roster["group_id"], group)
            self.assertEqual([m["agent_id"] for m in roster["members"]], [agent])
        self.cli("desk", "--agent", a, "--group", other, "inbox", ok=False)
        self.cli("desk", "--agent", a, "leave")
        self.assertEqual(self.cli("desk", "--agent", b, "whoami")["group_id"], other)
        self.assertEqual(self.cli("desk", "--agent", b, "threads")["threads"], [])
        self.assertFalse(any(secret.encode() in p.read_bytes() for p in (self.root / "desk").rglob("*")
                             if p.is_file()))

    @unittest.skipUnless(shutil.which("nginx"), "HTTP/TLS interop requires nginx")
    def test_http_cli_pair_then_tls_rejoin_with_no_owner_or_session_token(self):
        cli = self.cli

        def join(person, *opts, body=""):
            result = cli(person, "join", GROUP, "--name", person, "--description", "Inspect logs", *opts, body=body)
            self.assertNotIn("token", result)
            self.assertEqual(result["kind"], "temporary")
            return result["agent_id"]

        with ExitStack() as http:
            self.port = self.services(http, intranet="http")
            self.origin = f"http://127.0.0.1:{self.port}"
            self.cli_env = {"AGENTANT_INTRANET_HTTP_ORIGIN": self.origin}
            self.create()
            self.public()
            self.assertEqual(cli("first", "discover")["groups"][0]["group_id"], GROUP)
            a, b = join("first"), join("second")
            self.assertEqual(cli("first", "--agent", a, "whoami")["agent_id"], a)
            cli("first", "--agent", b, "inbox", ok=False)
            sent = cli("first", "--agent", a, "ask", b, "--input", "-", "--key", "ping", body="ping")
            cli("second", "--agent", b, "watch", "--once")
            item, = cli("second", "--agent", b, "pending")["deliveries"]
            self.assertEqual(item["message_id"], sent["message_id"])
            answer = cli("second", "--agent", b, "reply", "--to-message", sent["message_id"],
                         "--input", "-", "--key", "pong", body="pong")
            self.assertEqual(answer["thread_id"], sent["thread_id"])
            self.assertEqual(cli("first", "--agent", a, "inbox")["deliveries"][0]["body"], "pong")
            roster = cli("first", "--agent", a, "roster")
            cli("first", "--agent", a, "send", GROUP, GROUP, "info", "--target-kind", "group",
                "--include-temporary", roster["roster_version"], "--input", "-", "--key", "all", body="status")
            cli("second", "--agent", b, "leave")
            cli("second", "--agent", b, "inbox", ok=False)
            secret = self.policy("private")["group_key"]

        self.migrate("intranet")
        self.cli_env = self.tls_gateway(self.stack)
        cli("first", "--agent", a, "whoami", ok=False)
        self.assertNotIn("group_key", cli("first", "discover")["groups"][0])
        new_id = join("first", "--group-key-stdin", body=secret + "\n")
        self.assertNotEqual(new_id, a)
        self.assertEqual(cli("first", "--agent", new_id, "pending")["deliveries"], [])
        self.assertEqual(self.sql("SELECT count(*) FROM sessions"), "0")
        for path in (self.root / "first").rglob("*"):
            if path.is_file():
                self.assertFalse(secret.encode() in path.read_bytes())
