"""Phase 1A identity and revocation, with real transactions on disposable PG16."""

from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
import threading

from sandbox import BIN
from test_service import CLAIM, EVENTS, GROUP, INBOX, RESOLVE, SEND, VERSION, LabCase, message

API = "/ant/v1"
LOGINS = API + "/logins"
SESSIONS = API + "/sessions"
AGENTS = API + "/agents"
GROUPS = API + "/groups"
MINE = API + "/me/"
DEVICE = "device-one"


class Identity(LabCase):
    def login(self, owner, alias, device=DEVICE):
        result = self.request(LOGINS, owner, {"device_id": device}, f"login-{alias}", status=201)
        self.assertEqual(result["status"], "logged_in")
        self.lab.tokens[alias] = result.pop("token")
        return result

    def issue(self, actor, group, agent, alias, device=DEVICE):
        body = {"group_id": group, "agent_id": agent, "device_id": device}
        result = self.request(SESSIONS, actor, body, "session-" + alias, status=201)
        self.assertEqual(result["status"], "issued")
        self.lab.tokens[alias] = result.pop("token")
        return result

    def delete(self, path, actor, key, status=200, **kwargs):
        return self.request(path, actor, key=key, method="DELETE", status=status, **kwargs)

    def resolve(self, actor, action, key, **kwargs):
        return self.request(RESOLVE, actor, {"operation": "owner", "action": action}, key, **kwargs)

    def test_authorization_schema_required_and_no_legacy_issuance(self):
        self.request("/readyz", None)
        self.sql("""
            SET ROLE ant_proxy;
            DO $$ BEGIN
                INSERT INTO sessions (token_hash,workspace_id,group_id,agent_id,membership_epoch,expires_at,revoked_at)
                VALUES (decode(repeat('00',32),'hex'),'lab','pd-routing','cache-b',1,now()+interval '1 hour',now());
                RAISE EXCEPTION 'proxy created a session without a login';
            EXCEPTION WHEN insufficient_privilege THEN NULL; END $$;
            RESET ROLE;
            ALTER VIEW current_sessions RENAME TO unavailable_sessions;
        """)
        self.request("/readyz", None, status=503)
        self.request("/healthz", None)
        self.sql("ALTER VIEW unavailable_sessions RENAME TO current_sessions")
        self.request("/readyz", None)

    def test_external_read_discards_inflight_result_after_policy_or_binding_change(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.issue("b", "pd-routing", "cache-b", "reader")
        # Owner and reader are passed through a private pipe, never as arguments.
        result = subprocess.run(
            [BIN / "examples/lab_view"], input=json.dumps([self.lab.tokens["a"], self.lab.tokens["reader"]]),
            env={**self.lab.env, "ANTCOLONY_LAB_SOCKET": str(self.lab.root)},
            text=True, capture_output=True, timeout=15,
        )
        self.assertFalse(any(t in result.stdout + result.stderr for t in self.lab.tokens.values()))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.request(INBOX, "reader", status=401)
        self.request(INBOX, "review-c", status=401)
        self.request(INBOX, "route-a")

    def test_different_principals_and_fresh_group_without_implicit_agents(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.login("user-c", "c")
        self.login("other-user-b", "other-b")
        for actor in ("user-a", "route-a"):
            self.request(MINE + "agents", actor, status=401)
            self.request(GROUPS, actor, {"group_id": "private"}, "create", status=401)
        self.request(INBOX, "a", status=401)
        self.request(LOGINS, "a", {"device_id": DEVICE}, "bad", status=401)
        self.request(AGENTS, "a", {"agent_id": "spoof", "owner_id": "user-b"}, "bad", status=400)
        self.request(AGENTS, "a", {"agent_id": ".."}, "bad", status=400)
        self.request(AGENTS, "a", {"agent_id": "cache-b"}, "existing", status=409)
        self.request(AGENTS, "a", {"agent_id": "notes-a"}, "notes", status=201)
        self.assertEqual(self.request(MINE + "agents", "a")["agents"],
                         [{"agent_id": "notes-a"}, {"agent_id": "route-a"}])
        self.assertEqual(self.request(MINE + "agents", "b")["agents"], [{"agent_id": "cache-b"}])
        self.request(GROUPS, "a", {"group_id": "lab-two"}, "new", status=201)
        group = GROUPS + "/lab-two"
        before = self.request(MINE + "groups", "a")
        self.assertIn({"group_id": "lab-two", "role": "owner"}, before["memberships"])
        self.assertNotIn("lab-two", {entry["group_id"] for entry in before["groups"]})
        session = {"group_id": "lab-two", "agent_id": "route-a", "device_id": DEVICE}
        self.request(SESSIONS, "a", session, "not-bound", status=404)
        self.request(group + "/join", "a", {"agent_id": "route-a"}, "choose", status=201)
        self.request(SESSIONS, "a", {**session, "agent_id": "notes-a"}, "not-bound", status=404)
        self.request(SESSIONS, "a", {**session, "device_id": "other"}, "device", status=403)
        self.request(SESSIONS, "b", session, "not-mine", status=404)
        self.request(group + "/join", "b", {"agent_id": "cache-b"}, "no-invite", status=404)
        invite = self.request(group + "/invitations", "a", {"user_id": "user-b"}, "invite", status=201)
        invitation = invite["invitation_id"]
        self.assertEqual(self.request(MINE + "invitations", "b")["invitations"], [
            {"invitation_id": invitation, "group_id": "lab-two", "invited_by": "user-a"},
        ])
        for actor in ("a", "c", "other-b"):
            self.assertEqual(self.request(MINE + "invitations", actor)["invitations"], [])
        join = {"agent_id": "cache-b", "invitation_id": invitation}
        for actor, agent in (("b", "route-a"), ("c", "review-c"), ("other-b", "cache-b")):
            self.request(group + "/join", actor, {**join, "agent_id": agent}, "join", status=404)
        self.request(group + "/join", "b", join, "join", status=201)
        self.assertEqual(self.request(MINE + "invitations", "b")["invitations"], [])
        self.request(group + "/invitations", "b", {"user_id": "user-c"}, "invite", status=403)
        self.delete(group + "/members/user-a", "b", "remove", status=403)
        self.delete(group + "/members/user-a", "a", "remove", status=403)
        self.issue("a", "lab-two", "route-a", "left")
        self.issue("b", "lab-two", "cache-b", "right")
        self.assertEqual(self.request(MINE + "groups", "right"), {
            "groups": [{"group_id": "lab-two", "agent_id": "cache-b", "membership_epoch": 1}],
        })
        sent = self.request(group + "/messages", "left", message(), "send", status=201)
        self.assertEqual(self.request(group + "/inbox", "right")["deliveries"][0]["message_id"],
                         sent["message_id"])
        self.request(INBOX, "right", status=404)
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])

    def test_cross_proxy_retries_do_not_issue_two_credentials_or_replay_secrets(self):
        _, other = self.lab.proxy()
        first = self.login("user-a", "a")
        self.assertEqual(self.request(LOGINS, "user-a", {"device_id": DEVICE}, "login-a",
                                      status=201, port=other), first)
        self.request(LOGINS, "user-a", {"device_id": "other"}, "login-a", status=409)
        self.login("user-b", "b")
        self.login("user-a", "a2", "device-two")
        body = {"group_id": "pd-routing", "agent_id": "route-a", "device_id": DEVICE}
        gate = threading.Barrier(4)

        def issue(index):
            gate.wait(timeout=10)
            result = self.request(SESSIONS, "a", body, "same", status=201, port=(self.port, other)[index % 2])
            return result.pop("token", None), result

        with ThreadPoolExecutor(max_workers=4) as pool:
            issued = list(pool.map(issue, range(4)))
        tokens = [token for token, _ in issued if token]
        self.assertEqual(len(tokens), 1)
        self.lab.tokens["selected"] = tokens[0]
        self.assertEqual(len({r["session_id"] for _, r in issued}), 1)
        receipt = issued[0][1]
        self.assertEqual(self.resolve("a2", "issue_session", "same", port=other),
                         {"status": "committed", "result": receipt})
        self.assertEqual(self.resolve("b", "issue_session", "same"), {"status": "unknown"})
        self.request(RESOLVE, "a", {"operation": "owner", "action": "issue_session", "owner_id": "user-b"},
                     "same", status=400)
        self.request(SESSIONS, "a", {**body, "group_id": "isolated-lab"}, "same", status=409)
        self.assertEqual(self.sql("SELECT count(*) FROM identity_events WHERE action='issue_session'"), "1")
        log = self.sql("SELECT row_to_json(e) FROM identity_events e") + (self.lab.root / "service.log").read_text()
        self.assertFalse(any(token in log for token in self.lab.tokens.values()))
        self.assertNotIn('"token"', log)
        self.assertEqual(self.sql("SELECT count(*) FROM sessions WHERE login_id IS NOT NULL"), "1")
        path = SESSIONS + "/" + receipt["session_id"]
        self.delete(path, "b", "deny", status=404)
        self.delete(path, "a2", "revoke")
        self.request(INBOX, "selected", status=401, port=other)
        self.resolve("a", "issue_session", "same", status=404)
        self.request(SESSIONS, "a", body, "same", status=404)
        self.assertEqual(self.resolve("a", "revoke_session", "revoke")["result"]["status"], "revoked")

    def test_logout_only_closes_one_device_and_its_sessions(self):
        first = self.login("user-a", "a")
        second = self.login("user-a", "a2", "device-two")
        self.issue("a", "pd-routing", "route-a", "selected")
        self.issue("a", "isolated-lab", "route-a", "separate")
        self.issue("a2", "pd-routing", "route-a", "other-device", "device-two")
        self.delete(LOGINS + "/" + second["login_id"], "a", "wrong", status=404)
        self.delete(LOGINS + "/" + first["login_id"], "a", "out")
        for actor in ("a", "selected", "separate"):
            self.request(MINE + "groups", actor, status=401)
        self.request(INBOX, "other-device")
        self.request(MINE + "agents", "a2")
        # Reverting a mutable row from a stale backup cannot override the fence.
        self.sql("UPDATE owner_logins SET revoked_at=NULL; UPDATE sessions SET revoked_at=NULL;")
        self.request(MINE + "agents", "a", status=401)
        self.request(INBOX, "selected", status=401)
        self.sql("UPDATE owner_logins SET expires_at=now()-interval '1 second'")
        self.request(MINE + "agents", "a2", status=401)
        self.request(INBOX, "other-device", status=401)
        self.request(INBOX, "route-a")

    def test_session_issuance_cannot_escape_a_concurrent_removal(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        _, other = self.lab.proxy()
        gate = threading.Barrier(2)

        def issue():
            body = {"group_id": "pd-routing", "agent_id": "cache-b", "device_id": DEVICE}
            gate.wait(timeout=10)
            conn = self.open_request(SESSIONS, "b", body, "race", port=other)
            try:
                with conn.getresponse() as response:
                    return response.status, json.loads(response.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=1) as pool:
            future = pool.submit(issue)
            gate.wait(timeout=10)
            self.delete(GROUP + "/members/user-b", "a", "remove")
            status, result = future.result()
        self.assertIn(status, (201, 404))
        if status == 201:
            self.lab.tokens["issued"] = result["token"]
            self.request(INBOX, "issued", status=401)
            self.resolve("b", "issue_session", "race", status=404)
        else:
            self.assertEqual(self.resolve("b", "issue_session", "race"), {"status": "unknown"})
        self.assertEqual(self.sql("""
            SELECT count(*) FROM sessions WHERE workspace_id='lab' AND group_id='pd-routing'
              AND agent_id='cache-b' AND revoked_at IS NULL
        """), "0")

    def test_remove_fences_all_agents_and_old_claims_rejoin_restores_no_history(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.request(AGENTS, "b", {"agent_id": "extra-b"}, "extra", status=201)
        self.request(GROUP + "/join", "b", {"agent_id": "extra-b"}, "join-extra", status=201)
        self.issue("b", "pd-routing", "extra-b", "extra")
        self.issue("b", "pd-routing", "cache-b", "selected")
        self.request(CLAIM, "selected", VERSION, "claim")
        sent = self.request(SEND, data=message(), key="old-message", status=201)
        before = self.request(INBOX, "selected")
        old_cursor = before["deliveries"][0]["delivery_id"]
        _, other = self.lab.proxy()
        conn = self.open_request(EVENTS, "selected", port=other)
        self.addCleanup(conn.close)
        with conn.getresponse() as stream:
            for position in (1, 2):
                self.assertTrue(stream.readline().startswith(b"id:"))
                hint = json.loads(stream.readline().removeprefix(b"data:"))
                self.assertEqual(hint["position"], position)
                self.assertFalse(stream.readline().strip())
            # The quiet stream must reauthorize and close even when there
            # is no Worker and the optional post-commit wake-up cannot run.
            self.sql("REVOKE EXECUTE ON FUNCTION pg_notify(text,text) FROM PUBLIC")
            removal = self.delete(GROUP + "/members/user-b", "a", "remove")
            self.assertEqual(stream.read(), b"")
        for actor in ("cache-b", "selected", "extra"):
            self.request(INBOX, actor, status=401, port=other)
        self.request(INBOX, "other-workspace")
        self.assertFalse(self.request(MINE + "groups", "b")["memberships"])
        self.assertEqual(self.sql("SELECT count(*),count(DISTINCT policy_rev) FROM revocation_log"), "3|1")
        self.assertEqual(self.sql("SELECT assignee_id,assignment_epoch,suspended_at IS NOT NULL FROM items"),
                         "cache-b|2|t")
        self.request(CLAIM, data={"item_version": 3, "plan_rev": "plan-4"}, key="taken", status=409)
        self.request(GROUP + "/join", "b", {"agent_id": "extra-b"}, "join-extra", status=404)
        self.request(GROUP + "/join", "b", {"agent_id": "cache-b"}, "no-invite", status=404)
        invite = self.request(GROUP + "/invitations", "a", {"user_id": "user-b"}, "new", status=201)
        body = {"agent_id": "cache-b", "invitation_id": invite["invitation_id"]}
        binding = self.request(GROUP + "/join", "b", body, "fresh", status=201)
        self.assertEqual(binding["membership_epoch"], 2)
        self.issue("b", "pd-routing", "cache-b", "new-b")
        # Retrying the old removal must not evict the new membership.
        self.assertEqual(self.delete(GROUP + "/members/user-b", "a", "remove", port=other), removal)
        fresh = self.request(INBOX, "new-b")
        self.assertNotEqual(before["view_id"], fresh["view_id"])
        self.assertEqual(fresh["deliveries"], [])
        self.request(INBOX + "?after=" + old_cursor, "new-b", status=410)
        self.request(EVENTS, "new-b", last=hint["event_id"], status=410)
        self.request(SEND, "new-b", {**message("route-a"), "reply_to": sent["message_id"]}, "reply", status=404)
        self.request(CLAIM, "new-b", VERSION, "claim", status=404)
        self.request(SEND, data=message(), key="new-message", status=201)
        self.assertEqual(self.request(INBOX, "new-b")["deliveries"][0]["seq"], 1)

    def test_group_only_agent_disable_and_replayed_revocation_ledger(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.delete(GROUP + "/agents/route-a", "b", "no", status=404)
        self.delete(GROUP + "/agents/route-a", "a", "disable")
        self.request(INBOX, "route-a", status=401)
        self.request(INBOX, "second-device", status=401)
        self.request("/ant/v1/groups/isolated-lab/inbox", "isolated")
        self.request(SEND, "cache-b", message("route-a"), "deny", status=404)
        self.assertIn({"group_id": "pd-routing", "role": "owner"}, self.request(MINE + "groups", "a")["memberships"])
        # Simulate replaying an independent metadata copy *before* reopening
        # access to an older mutable snapshot, all in the private lab.
        copy = self.lab.root / "fences.csv"
        self.sql(f"COPY revocation_log TO '{copy}' WITH CSV;")
        self.sql(f"""
            BEGIN;
            TRUNCATE revocation_log;
            UPDATE sessions SET revoked_at=NULL;
            UPDATE group_agents SET active=true;
            COPY revocation_log FROM '{copy}' WITH CSV;
            COMMIT;
        """)
        self.request(INBOX, "route-a", status=401)
        self.request(SEND, "cache-b", message("route-a"), "deny", status=404)
        self.assertFalse(any(t in copy.read_text() for t in self.lab.tokens.values()))
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_proxy','revocation_log','UPDATE'),
                   has_table_privilege('ant_proxy','revocation_log','DELETE'),
                   has_table_privilege('ant_proxy','login_proofs','INSERT'),
                   has_table_privilege('ant_worker','identity_events','SELECT');
        """), "f|f|f|f")

    def test_owner_and_member_unbind_are_not_interchangeable(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.request(AGENTS, "b", {"agent_id": "second-b"}, "register", status=201)
        self.request(GROUP + "/join", "b", {"agent_id": "second-b"}, "bind", status=201)
        self.issue("b", "pd-routing", "second-b", "second")
        self.delete(GROUP + "/agents/cache-b", "b", "own")
        self.request(INBOX, "cache-b", status=401)
        self.request(INBOX, "second")
        bound = self.request(GROUP + "/join", "b", {"agent_id": "cache-b"}, "rebind", status=201)
        self.assertEqual(bound["membership_epoch"], 2)
        self.issue("b", "pd-routing", "cache-b", "rebound")
        self.delete(GROUP + "/agents/cache-b", "a", "admin")
        self.request(INBOX, "rebound", status=401)
        self.request(INBOX, "second")
        self.request(GROUP + "/join", "b", {"agent_id": "cache-b"}, "again", status=403)
        self.resolve("b", "join", "rebind", status=404)

    def test_invitation_expiry_failure_rollback_and_receipt_lifetime(self):
        self.login("user-a", "a")
        self.login("user-b", "b")
        self.request(GROUPS, "a", {"group_id": "next"}, "group", status=201)
        group = GROUPS + "/next"
        invitation = self.request(group + "/invitations", "a", {"user_id": "user-b"}, "i", status=201)
        self.sql("UPDATE invitations SET expires_at=now()-interval '1 second'")
        self.assertFalse(self.request(MINE + "invitations", "b")["invitations"])
        self.request(group + "/join", "b", {"agent_id": "cache-b", "invitation_id": invitation["invitation_id"]},
                     "join", status=404)
        valid = self.request(group + "/invitations", "a", {"user_id": "user-b"}, "i2", status=201)
        body = {"agent_id": "cache-b", "invitation_id": valid["invitation_id"]}
        self.sql("""
            CREATE FUNCTION stop_change() RETURNS trigger LANGUAGE plpgsql AS
                $$ BEGIN RAISE EXCEPTION 'synthetic rollback'; END $$;
            CREATE TRIGGER fail_change BEFORE INSERT ON identity_events
                FOR EACH ROW EXECUTE FUNCTION stop_change();
        """)
        self.request(group + "/join", "b", body, "join", status=503)
        self.assertEqual(len(self.request(MINE + "invitations", "b")["invitations"]), 1)
        self.assertEqual(self.resolve("b", "join", "join"), {"status": "unknown"})
        self.delete(GROUP + "/members/user-b", "a", "remove", status=503)
        self.assertEqual(self.sql("SELECT count(*) FROM revocation_log"), "0")
        self.request(INBOX, "cache-b")
        self.sql("DROP TRIGGER fail_change ON identity_events")
        result = self.request(group + "/join", "b", body, "join", status=201)
        self.sql("UPDATE identity_events SET created_at=now()-interval '25 hours' WHERE action='join'")
        self.request(group + "/join", "b", body, "join", status=410)
        self.assertEqual(self.resolve("b", "join", "join")["result"], result)
        self.sql("UPDATE identity_events SET created_at=now()-interval '8 days' WHERE action='join'")
        self.assertEqual(self.resolve("b", "join", "join"), {"status": "unknown"})
        self.request(group + "/join", "b", body, "join", status=410)
