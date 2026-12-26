"""D05: real CLI processes, one private HOME, loopback proxy and disposable PG16."""

from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
import unittest

from sandbox import BIN, ROOT, disposable


class IdentityCli(unittest.TestCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        _, port = self.lab.proxy()
        self.env = {**self.lab.env, "ANTCOLONY_URL": f"http://127.0.0.1:{port}"}
        self.store = self.lab.root / ".antcolony"
        for person in ("user-a", "user-b", "user-c"):
            proof = self.lab.root / person
            proof.touch(mode=0o600)
            proof.write_text(self.lab.tokens[person], encoding="ascii")

    def credentials(self):
        secrets = set(self.lab.tokens.values())
        if self.store.exists():
            self.assertEqual(self.store.stat().st_mode & 0o777, 0o700)
            for path in self.store.glob("*.json"):
                self.assertEqual(path.stat().st_mode & 0o777, 0o600)
                text = path.read_text(encoding="utf-8")
                self.assertFalse(any(proof in text for proof in self.lab.tokens.values()))
                for profile in json.loads(text)["profiles"]:
                    secrets.add(profile["login"]["token"])
                    secrets.update(s["token"] for s in profile["sessions"])
        return secrets

    def cli(self, *args, status=0, owner=None, device=None, legacy=None):
        flags = ["--json", "--non-interactive"]
        if owner:
            flags.extend(["--owner", owner])
        if device:
            flags.extend(["--device", device])
        env = dict(self.env)
        if legacy:
            env["ANTCOLONY_TOKEN"] = self.lab.tokens[legacy]
        secrets = self.credentials()
        out = subprocess.run(
            [BIN / "antcolony", *flags, *args], env=env, cwd=ROOT, stdin=subprocess.DEVNULL,
            capture_output=True, text=True, timeout=20,
        )
        # Check both sides of a grant/revocation before reporting any diagnostic.
        text = out.stdout + out.stderr
        self.assertFalse(any(t in text for t in secrets | self.credentials()))
        self.assertFalse('"token"' in text)
        self.assertEqual(out.returncode, status, f"Unexpected exit code for {args[0]}")
        self.assertEqual(bool(out.stdout), status in (0, 6))
        self.assertFalse(out.stdout and out.stderr)
        return json.loads(text)

    def login(self, person, device="desk"):
        result = self.cli("login", "--proof-file", self.lab.root / person,
                          "--key", f"login-{device}", device=device)
        self.assertEqual((result["status"], result["owner_id"], result["device_id"]),
                         ("logged_in", person, device))
        return result

    def test_new_group_owner_invitation_agent_selection_and_revocation(self):
        for person in ("user-a", "user-b", "user-c"):
            self.login(person)
        self.assertEqual(self.cli("groups", status=2)["code"], "selection_required")

        def a(*args, **kwargs):
            return self.cli(*args, owner="user-a", **kwargs)

        def b(*args, **kwargs):
            return self.cli(*args, owner="user-b", **kwargs)

        self.assertEqual(a("agents")["agents"], [{"agent_id": "route-a"}])
        self.assertEqual(b("agents")["agents"], [{"agent_id": "cache-b"}])
        group = "cli-team"
        # Same key, different Owner or action: independent operations.
        registered = a("agent", "register", "notes-a", "--key", "first")
        b("agent", "register", "notes-b", "--key", "first")
        created = a("group", "create", group, "--key", "first")
        for action, receipt in [("register_agent", registered), ("create_group", created)]:
            self.assertEqual(a("resolve", "owner", action, "--key", "first"),
                             {"status": "committed", "result": receipt})
        self.assertEqual(b("resolve", "owner", "create_group", "--key", "first", status=6),
                         {"status": "unknown"})
        before = a("groups")
        self.assertIn({"group_id": group, "role": "owner"}, before["memberships"])
        self.assertNotIn(group, {entry["group_id"] for entry in before["groups"]})
        a("session", "issue", group, "--agent", "notes-a", "--key", "unbound", status=4)
        a("group", "join", group, "--agent", "notes-a", "--key", "join")
        invite = a("group", "invite", group, "user-b", "--key", "invite")
        invitation = invite["invitation_id"]
        self.assertEqual(b("invitations")["invitations"], [
            {"invitation_id": invitation, "group_id": group, "invited_by": "user-a"},
        ])
        self.assertEqual(self.cli("invitations", owner="user-c")["invitations"], [])
        self.cli("group", "join", group, "--agent", "review-c", "--invitation", invitation,
                 "--key", "wrong-person", owner="user-c", status=4)
        b("group", "join", group, "--agent", "notes-b", "--key", "missing", status=4)
        b("group", "join", group, "--agent", "notes-b", "--invitation", invitation, "--key", "join")
        self.assertEqual(b("invitations")["invitations"], [])
        b("group", "join", group, "--agent", "cache-b", "--key", "second")
        a("session", "issue", group, "--agent", "notes-a", "--key", "notes")

        def issue(agent):
            return b("session", "issue", group, "--agent", agent, "--key", agent)

        with ThreadPoolExecutor(max_workers=2) as pool:
            notes, cache = pool.map(issue, ("notes-b", "cache-b"))
        self.assertEqual(issue("notes-b"), notes)
        self.assertEqual(b("resolve", "owner", "issue_session", "--key", "notes-b")["result"], notes)
        self.assertEqual(b("inbox", group, status=2)["code"], "selection_required")
        self.assertEqual(b("watch", "--once", "--group", group, status=2)["code"], "selection_required")
        sent = a("send", group, "notes-b", "question", "--body", "Synthetic check", "--key", "letter")
        self.assertEqual(a("resolve", "send_message", group, "--key", "letter")["result"], sent)
        hint = b("watch", "--group", group, "--agent", "notes-b", "--once")
        self.assertEqual(hint["type"], "inbox.updated")
        page = b("inbox", group, "--session", notes["session_id"])
        self.assertEqual(page["deliveries"][0]["message_id"], sent["message_id"])
        self.assertFalse(b("inbox", group, "--agent", "cache-b")["deliveries"])
        b("inbox", "pd-routing", "--session", notes["session_id"], status=3)

        a("group", "disable-agent", group, "notes-b", "--key", "off")
        self.assertEqual(b("inbox", group, "--agent", "notes-b", status=3)["code"], "unauthenticated")
        b("members", group, "--session", cache["session_id"])
        a("group", "remove-member", group, "user-b", "--key", "remove")
        self.assertEqual(b("inbox", group, "--agent", "cache-b", status=3)["code"], "unauthenticated")
        self.assertNotIn(group, {m["group_id"] for m in b("groups")["memberships"]})
        self.assertFalse(self.cli("inbox", "pd-routing", legacy="cache-b")["deliveries"])

    def test_services_devices_and_groups_do_not_share_a_default(self):
        first = self.login("user-a")
        self.assertEqual(self.login("user-a"), first)
        self.login("user-a", "laptop")
        self.assertEqual(self.cli("agents", owner="user-a", status=2)["code"], "selection_required")
        _, other_port = self.lab.proxy()
        other = f"http://127.0.0.1:{other_port}"
        self.cli("groups", "--server", other, status=3)
        # Same DB behind another origin: a metadata-only replay cannot import a bearer.
        replay = self.cli("login", "--server", other, "--proof-file", self.lab.root / "user-a",
                          "--key", "login-desk", device="desk")
        self.assertEqual(replay, first)
        self.cli("groups", "--server", other, status=3)
        self.cli("login", "--server", other, "--proof-file", self.lab.root / "user-a", device="desk")
        self.cli("groups", "--server", other)
        self.cli("logout", "--server", other)
        group = "pd-routing"

        def issue(device, target):
            return self.cli("session", "issue", target, "--agent", "route-a",
                            "--key", f"{device}-{target}", device=device)

        desk = issue("desk", group)
        laptop = issue("laptop", group)
        isolated = issue("desk", "isolated-lab")
        self.cli("watch", "--once", "--agent", "route-a", device="desk", status=2)
        self.cli("inbox", group, "--session", desk["session_id"], device="laptop", status=3)
        self.cli("inbox", group, "--session", isolated["session_id"], status=3)
        self.assertEqual(self.cli("groups", "--session", desk["session_id"]), {
            "groups": [{"group_id": group, "agent_id": "route-a", "membership_epoch": 1}],
        })
        claim = self.cli("claim", group, "t-42", "item-1", "--item-version", "1",
                         "--plan-rev", "plan-4", "--key", "claim", device="laptop")
        result = self.cli("resolve", "claim_item", group, "t-42", "item-1", "--key", "claim", device="desk")
        self.assertEqual(result["result"], claim)
        revoked = self.cli("session", "revoke", desk["session_id"], "--key", "stop", device="laptop")
        self.assertEqual(self.cli("resolve", "owner", "revoke_session", "--key", "stop",
                                  device="desk")["result"], revoked)
        self.cli("inbox", group, "--session", desk["session_id"], status=3)
        self.cli("inbox", "isolated-lab", device="desk")
        self.assertEqual(self.cli("logout", device="desk")["login_id"], first["login_id"])
        self.cli("agents", device="desk", status=3)
        self.cli("groups", "--session", isolated["session_id"], status=3)
        self.cli("inbox", group, "--session", laptop["session_id"])
        self.cli("logout", device="laptop")
        self.cli("groups", status=3)
        self.assertTrue(self.credentials() == set(self.lab.tokens.values()))
