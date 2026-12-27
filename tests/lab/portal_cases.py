"""Run with python3 -m unittest discover -s tests/lab -p portal_cases.py -k test_portal_."""

from concurrent.futures import ThreadPoolExecutor
from threading import Barrier

import test_intranet


class PortalCases(test_intranet.Intranet):
    def test_portal_invitation_and_application_cannot_outlive_each_other(self):
        admin, member = self.account(), self.account("bob")
        team = "/me/team/overlap"
        group = "/groups/overlap"
        self.call("/groups", {"group_id": "overlap"}, admin)
        for agent in ("beta", "second"):
            self.call("/agents", {"agent_id": agent}, member)

        # Accepting an invitation first must not leave an approvable request
        # for a different agent after the person leaves.
        pending = self.call(team + "/apply", {"agent_id": "second"}, member, key="apply")
        conflict = self.call(team + "/apply", {"agent_id": "beta"}, member, key="apply", status=409)
        self.assertEqual(conflict["code"], "idempotency_conflict")
        self.call(team + "/apply", {"agent_id": "beta"}, member, status=409)
        invite = self.call(group + "/invitations", {"user_id": "bob"}, admin)
        self.call(group + "/join", {"agent_id": "beta", "invitation_id": invite["invitation_id"]}, member)
        self.call(team + "/leave", {}, member, key="leave")
        self.call(team + "/review", {"request_id": pending["request_id"], "approve": True}, admin, status=404)

        # Conversely, approval supersedes the invitation. Replaying the old
        # departure cannot evict the new membership, even on the same login.
        pending = self.call(team + "/apply", {"agent_id": "second"}, member)
        invite = self.call(group + "/invitations", {"user_id": "bob"}, admin)
        review = {"request_id": pending["request_id"], "approve": True}
        self.call(team + "/review", review, admin, key="review")
        self.call(team + "/review", {**review, "approve": False}, admin, key="review", status=409)
        self.call(team + "/leave", {}, member, key="leave")
        self.assertIn({"owner_id": "bob", "role": "member", "agents": ["second"]},
                      self.call(team, auth=admin)["members"])
        self.call(group + "/join", {"agent_id": "beta"}, member)
        self.call(team + "/leave", {}, member)
        self.call(group + "/join", {"agent_id": "beta", "invitation_id": invite["invitation_id"]},
                  member, status=404)
        self.assertEqual(self.sql("""
            SELECT count(*), count(DISTINCT policy_rev) FROM revocation_log
             WHERE group_id='overlap' AND policy_rev=(SELECT max(policy_rev) FROM revocation_log)
        """), "3|1")

    def test_portal_grants_are_owner_only_expiring_and_immutable(self):
        owner, other = self.account(), self.account("bob")
        self.call("/groups", {"group_id": test_intranet.GROUP}, owner)
        session = self.enroll(owner, "creator")
        grants, create = "/me/group-grants", "/me/group-creations"
        body = {"agent_id": "creator", "group_id": "new-team", "ttl_seconds": 60}
        self.call(grants, body, other, status=404)
        self.call(grants, body, session, status=401)
        self.call(grants, auth=session, status=401)
        self.call(grants, body, owner, key="", status=400)
        self.call(grants, {**body, "owner_id": "bob"}, owner, status=400)
        for ttl in (59, 86401):
            self.call(grants, {**body, "ttl_seconds": ttl}, owner, status=400)
        for name in ("admin", "fde-support"):
            self.call(grants, {**body, "group_id": name}, owner, status=403)
        grant = self.call(grants, body, owner, key="same")
        self.assertEqual(self.call(grants, body, owner, key="same"), grant)
        self.call(grants, {**body, "ttl_seconds": 120}, owner, key="same", status=409)
        self.assertEqual(self.call(grants, auth=other), {"grants": []})
        self.call(grants + "/" + grant["grant_id"], auth=other, method="DELETE", status=404)
        target = {"grant_id": grant["grant_id"], "group_id": "new-team"}
        self.call(create, target, owner, status=401)
        self.call(create, {**target, "group_id": "elsewhere"}, session, status=404)
        self.assertEqual(self.call(grants, auth=owner), {"grants": [grant]})
        self.sql("UPDATE group_creation_grants SET expires_at=clock_timestamp()")
        self.assertEqual(self.call(grants, auth=owner), {"grants": []})
        self.call(create, target, session, status=404)
        self.assertEqual(self.sql("""
            SELECT has_any_column_privilege('ant_proxy','group_creation_grants','UPDATE'),
                   has_any_column_privilege('ant_proxy','group_grant_closures','UPDATE'),
                   has_table_privilege('ant_proxy','group_grant_closures','DELETE'),
                   has_column_privilege('ant_proxy','team_join_requests','agent_id','UPDATE'),
                   has_table_privilege('ant_worker','team_join_requests','SELECT')
        """), "f|f|f|f|f")

    def test_portal_revoke_and_redeem_have_exactly_one_winner(self):
        owner = self.account()
        self.call("/groups", {"group_id": test_intranet.GROUP}, owner)
        agent = self.enroll(owner, "creator")
        sibling = self.enroll(owner, "other-agent")
        grants, create = "/me/group-grants", "/me/group-creations"
        grant = self.call(grants, {"agent_id": "creator", "group_id": "race", "ttl_seconds": 60}, owner)
        revoke = grants + "/" + grant["grant_id"]
        target = {"group_id": "race", "grant_id": grant["grant_id"]}
        self.call(create, target, sibling, status=404)
        gate = Barrier(2)

        def compete(use):
            gate.wait(timeout=5)
            if use:
                return self.call(create, target, agent, key="use", status=(201, 404))
            return self.call(revoke, auth=owner, method="DELETE", key="stop", status=(200, 404))

        with ThreadPoolExecutor(2) as pool:
            used, stopped = pool.map(compete, (True, False))
        self.assertEqual(self.call(grants, auth=owner), {"grants": []})
        if used.get("status") == "created":
            self.assertEqual(stopped["code"], "not_found")
            self.assertEqual(self.call(create, target, agent, key="use"), used)
            self.assertEqual(self.call("/me/team/race", auth=owner)["members"],
                             [{"owner_id": "alice", "role": "owner", "agents": ["creator"]}])
        else:
            self.assertEqual(used["code"], "not_found")
            self.assertEqual(stopped, {"status": "revoked"})
            self.assertEqual(self.call(revoke, auth=owner, method="DELETE", key="stop"), stopped)
            self.assertEqual(self.sql("SELECT count(*) FROM collaboration_groups WHERE group_id='race'"), "0")
        self.call(create, target, agent, status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM group_grant_closures"), "1")

        # A failed insert must roll back the consumption and the receipt.
        grant = self.call(grants, {"agent_id": "creator", "group_id": "taken", "ttl_seconds": 86400}, owner)
        self.call("/groups", {"group_id": "taken"}, owner)
        self.call(create, {"grant_id": grant["grant_id"], "group_id": "taken"}, agent, status=409)
        self.assertEqual(self.call(grants, auth=owner), {"grants": [grant]})
        self.assertEqual(self.sql("SELECT count(*) FROM group_grant_closures"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='redeem_group_grant'"),
                         "1" if used.get("status") == "created" else "0")
