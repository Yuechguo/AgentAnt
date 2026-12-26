"""E01–E03: disposable identities, an actual source publication, and two private FDEs."""

import base64
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import secrets
import threading
import uuid

from sandbox import disposable
from support_lab import edition as public_case
from test_service import EVENTS, GROUP, LabCase, message


DESK = "/ant/v1/groups/fde-support"
EXPERTS = DESK + "/experts"
POLICIES = EXPERTS + "/policies"
EXPOSURE = EXPERTS + "/exposure"
QUESTIONS = EXPERTS + "/questions"
CORE = "/ant/v1/groups/triage-core"
RELEASES = CORE + "/triage/releases"
ADMIN, EXPERT, D, E, SOURCE = "support-admin", "support-expert", "fde-d", "fde-e", "case-owner"
POLICY = {"expert_id": EXPERT, "service": "首字延迟排查", "scope": "预热和统计窗口",
          "dataset": "triage-fde", "requesters": [D, E], "quota": 8, "ttl_seconds": 7200}
PIN = {"source_id": "triage-fde", "asset_id": "latency", "version": "public-1"}
REVIEW = {"reviewed": True, "evidence": PIN}
DEFER = {"reviewed": True, "evidence": None}
FIRST, SECOND = "a" * 40, "b" * 40


def release(version=FIRST, edition="public-1"):
    return public_case(version, edition)


class Experts(LabCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        self.sql = self.lab.sql
        _, self.port = self.lab.proxy(ANTCOLONY_FDE_LAB="1")
        self.marker = "internal-" + secrets.token_hex(16)
        for actor in (ADMIN, EXPERT, D, E, SOURCE):
            proof, owner, device = "proof-" + actor, "owner-" + actor, "device-" + actor
            self.sql(self.lab.proof_sql(proof, actor))
            login = self.request("/ant/v1/logins", proof, {"device_id": device}, "login", status=201)
            self.lab.tokens[owner] = login.pop("token")
            group = "triage-core" if actor == SOURCE else "fde-support"
            session = self.request("/ant/v1/sessions", owner,
                                   {"device_id": device, "group_id": group, "agent_id": actor},
                                   "issue", status=201)
            self.lab.tokens[actor] = session.pop("token")

    def confirmed(self, path, actor, data=None, key=None, **kwargs):
        return self.request(path, actor, data, key, owner="owner-" + actor, **kwargs)

    def enable(self, quota=4, requesters=(D, E)):
        approval = self.confirmed(POLICIES, ADMIN, POLICY, "approve")
        opening = {"policy_id": approval["policy_id"], "quota": quota, "ttl_seconds": 3600,
                   "requesters": list(requesters)}
        result = self.confirmed(EXPOSURE, EXPERT, opening, "open")
        self.assertLessEqual(result["expires_at"], approval["expires_at"])
        return opening, result["exposure_id"]

    @staticmethod
    def question(exposure, text="延迟升高，先查什么？", version="v4.2"):
        return {"exposure_id": exposure, "question": text, "product_version": version}

    def ingest(self, path, data=None, status=200):
        conn = self.open_request("/ingest/v1" + path, "case-site", data, uuid.uuid4().hex,
                                 method="POST", port=self.site_port)
        try:
            with conn.getresponse() as response:
                self.assertEqual(response.status, status, path)
                raw = response.read()
                return json.loads(raw) if raw else None
        finally:
            conn.close()

    def publish_basis(self, version=FIRST):
        """Do not mock readable_assets or grant an FDE access to the internal source."""
        if version == FIRST:
            digest = self.lab.mint_digest("case-site")
            self.sql(f"""INSERT INTO site_keys (workspace_id,group_id,source_id,token_hash,expires_at)
                VALUES ('lab','triage-core','triage-internal',decode('{digest}','hex'),now()+interval '1 hour')""")
            _, self.site_port = self.lab.ingest()
            self.confirmed(CORE + "/sources", SOURCE,
                           {"source_id": "triage-internal", "readers": [SOURCE]}, "register")
        preview = self.confirmed(CORE + "/sources/preview", SOURCE,
                                 {"source_id": "triage-internal"}, "preview-" + version)
        claim = self.ingest("/previews/claim")
        self.assertEqual(claim["preview_id"], preview["preview_id"])
        body = f"Internal case {self.marker} customer-{version} at /restricted/logs".encode()
        digest = sha256(body).hexdigest()
        manifest = {"source_revision": version, "selected": [{
            "asset_id": "core-12", "kind": "method", "locator": "armory/pd/core-12.md",
            "size_bytes": len(body), "digest": digest,
        }]}
        seal = sha256(json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        self.ingest(f"/previews/{claim['preview_id']}/manifest",
                    {**manifest, "lease_epoch": claim["lease_epoch"], "manifest_digest": seal}, 204)
        approved = self.confirmed(CORE + "/sources/triage-internal/approvals", SOURCE, {
            "preview_id": claim["preview_id"], "manifest_digest": seal,
            "readers": [SOURCE], "ttl_seconds": 7200,
        }, "approve-" + version)
        run = self.ingest("/runs/claim")
        self.assertEqual(run["run_id"], approved["run_id"])
        path = "/runs/" + run["run_id"]
        self.ingest(path + "/batches", {"lease_epoch": run["lease_epoch"], "batch_no": 0,
                    "digest": digest, "content": base64.b64encode(body).decode()})
        self.ingest(path + "/complete", {"lease_epoch": run["lease_epoch"], "batch_count": 1,
                    "manifest_digest": seal}, 202)
        self.wait_sql("""SELECT version FROM readable_assets WHERE workspace_id='lab'
            AND group_id='triage-core' AND agent_id='case-owner' AND asset_id='core-12'""", version)

    def test_default_closed_and_support_not_a_mailbox(self):
        _, closed = self.lab.proxy()
        self.request(EXPERTS, D, port=closed, status=403)
        self.confirmed(POLICIES, ADMIN, POLICY, "closed", port=closed, status=403)
        self.confirmed(RELEASES, SOURCE, release(), "closed", port=closed, status=403)
        self.assertEqual(self.request(EXPERTS, D), {"experts": []})
        # Console bootstrap may discover only the selected binding, never the roster.
        for actor in (D, E, EXPERT):
            binding, = self.request("/ant/v1/me/groups", actor)["groups"]
            self.assertEqual((binding["group_id"], binding["agent_id"], binding["membership_epoch"]),
                             ("fde-support", actor, 1))
        self.request(GROUP + "/experts", status=404)
        self.request(EXPERTS, "route-a", status=404)
        self.request(GROUP + "/inbox", D, status=404)
        self.confirmed(DESK + "/triage/releases", EXPERT, release(), "bad", status=404)
        self.request("/ant/v1/groups", "owner-" + D, {"group_id": "fde-support"}, "no", status=403)
        for path in (DESK + "/inbox", DESK + "/members", DESK + "/sources", EVENTS):
            self.request(path, D, status=404)
        for target in ({"kind": "agent", "id": EXPERT}, {"kind": "group", "id": "fde-support"}):
            self.request(DESK + "/messages", D, {**message(), "target": target}, "mail", status=404)
        self.request(DESK + "/knowledge/search", D, {"query": "core-12"}, "search", status=404)
        self.request(DESK + "/tasks/t-42/items/item-1/claim", D,
                     {"plan_rev": "plan-4", "item_version": 1}, "claim", status=404)
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_proxy','support_groups','INSERT'),
                   has_table_privilege('ant_proxy','triage_publishers','UPDATE'),
                   has_table_privilege('ant_worker','expert_questions','SELECT'),
                   has_table_privilege('ant_ingest','triage_releases','SELECT');
        """), "f|f|f|f")
        # The controlled registration, not the spelling, decides the group type.
        self.sql("""
            INSERT INTO collaboration_groups VALUES ('lab','another-desk');
            INSERT INTO support_groups VALUES ('lab','another-desk');
            INSERT INTO group_members (workspace_id,group_id,owner_id,owner_epoch)
                VALUES ('lab','another-desk','fde-d',1);
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
                VALUES ('lab','another-desk','fde-d',1,'fde-d');
        """)
        self.lab.session("other-desk", D, group="another-desk")
        other = "/ant/v1/groups/another-desk"
        self.assertFalse(self.request(other + "/experts", "other-desk")["experts"])
        self.request(other + "/inbox", "other-desk", status=404)
        _, exposure = self.enable()
        self.request(other + "/experts/questions", "other-desk", self.question(exposure), "cross", status=404)

    def test_admin_ceiling_expert_consent_and_no_enumeration(self):
        self.request(POLICIES, ADMIN, POLICY, "no-owner", status=403)
        self.confirmed(POLICIES, EXPERT, POLICY, "not-admin", status=403)
        self.confirmed(POLICIES, ADMIN, {**POLICY, "expert_id": ADMIN}, "self", status=404)
        self.confirmed(POLICIES, ADMIN, {**POLICY, "dataset": "triage-internal"}, "dataset", status=400)
        approved = self.confirmed(POLICIES, ADMIN, {**POLICY, "requesters": [D]}, "approve")
        self.assertFalse(self.request(EXPERTS, D)["experts"])
        self.assertFalse(self.confirmed(POLICIES, D)["policies"])
        policy, = self.confirmed(POLICIES, EXPERT)["policies"]
        self.assertEqual(policy["policy_id"], approved["policy_id"])
        self.assertIsNone(policy["exposure_id"])
        opening = {"policy_id": approved["policy_id"], "requesters": [D], "quota": 3, "ttl_seconds": 3600}
        self.request(EXPOSURE, EXPERT, opening, "no-owner", status=403)
        self.request(EXPOSURE, EXPERT, opening, "wrong", owner="owner-" + ADMIN, status=403)
        self.confirmed(EXPOSURE, D, opening, "not-mine", status=404)
        for change in ({"requesters": [D, E]}, {"quota": 9}, {"ttl_seconds": 7201}):
            self.confirmed(EXPOSURE, EXPERT, {**opening, **change}, "too-wide", status=403)
        opened = self.confirmed(EXPOSURE, EXPERT, opening, "open")
        self.assertEqual(self.confirmed(EXPOSURE, EXPERT, opening, "open"), opened)
        self.assertFalse(self.request(EXPERTS, E)["experts"])
        entry, = self.request(EXPERTS, D)["experts"]
        self.assertEqual(entry["expert_id"], EXPERT)
        self.assertNotIn("requesters", entry)
        ask = self.question(entry["exposure_id"])
        self.request(QUESTIONS, E, ask, "other", status=404)
        for other in ({"target": {"kind": "group"}}, {"recipients": [D, E]}, {"tool": "claim"},
                      {"asset_refs": [release()["basis"]]}, {"requester_id": E},
                      {"question": "https://internal.invalid/private"}, {"question": " "}):
            self.request(QUESTIONS, D, {**ask, **other}, "invalid", status=400)
        q = self.request(QUESTIONS, D, ask, "ask")["question_id"]
        self.confirmed(POLICIES + "/" + approved["policy_id"], EXPERT, key="admin",
                       method="DELETE", status=403)
        self.confirmed(POLICIES + "/" + approved["policy_id"], ADMIN, key="revoke", method="DELETE")
        self.assertFalse(self.request(EXPERTS, D)["experts"])
        self.assertFalse(self.request(QUESTIONS, EXPERT)["questions"])
        self.confirmed(f"{QUESTIONS}/{q}/answer", EXPERT, DEFER, "late", status=404)
        self.confirmed(EXPOSURE, EXPERT, opening, "open", status=404)

    def test_scoped_quota_idempotency_and_cross_proxy_race(self):
        _, exposure = self.enable(quota=1)
        _, second = self.lab.proxy(ANTCOLONY_FDE_LAB="1")
        question = self.question(exposure)
        self.sql("""
            CREATE FUNCTION reject_question_audit() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN RAISE EXCEPTION 'synthetic audit interruption'; END $$;
            CREATE TRIGGER reject_audit BEFORE INSERT ON audit_events FOR EACH ROW
                WHEN (NEW.operation='ask_expert') EXECUTE FUNCTION reject_question_audit();
        """)
        self.request(QUESTIONS, D, question, "same", status=503)
        self.sql("DROP TRIGGER reject_audit ON audit_events")
        self.assertEqual(self.sql("SELECT count(*) FROM expert_questions"), "0")
        self.assertEqual(self.request(EXPERTS, D)["experts"][0]["remaining"], 1)
        receipt = self.request(QUESTIONS, D, question, "same")
        self.assertEqual(self.request(QUESTIONS, D, question, "same", port=second), receipt)
        self.request(QUESTIONS, D, {**question, "question": "other"}, "same", status=409)
        self.request(QUESTIONS, D, question, "another", status=429)
        self.assertEqual(self.request(EXPERTS, E)["experts"][0]["remaining"], 1)
        gate = threading.Barrier(2)

        def ask(port):
            gate.wait(timeout=5)
            conn = self.open_request(QUESTIONS, E, question, str(port), port=port)
            try:
                with conn.getresponse() as response:
                    return response.status
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            self.assertEqual(sorted(pool.map(ask, [self.port, second])), [200, 429])
        self.assertEqual(self.sql("SELECT count(*) FROM expert_questions"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='ask_expert'"), "2")
        self.assertEqual(self.request(EXPERTS, E)["experts"][0]["remaining"], 0)

    def test_two_private_threads_owner_review_and_inflight_stop(self):
        self.publish_basis()
        self.confirmed(RELEASES, SOURCE, release(), "publish")
        opening, exposure = self.enable()
        d_mark, e_mark = secrets.token_hex(16), secrets.token_hex(16)
        d_ask, e_ask = self.question(exposure, d_mark), self.question(exposure, e_mark)
        d = self.request(QUESTIONS, D, d_ask, "ask")
        e = self.request(QUESTIONS, E, e_ask, "ask")
        d_path, e_path = (f"{QUESTIONS}/{row['question_id']}" for row in (d, e))
        self.assertNotEqual(d["thread_id"], e["thread_id"])
        self.assertEqual(len(self.request(QUESTIONS, EXPERT)["questions"]), 2)
        self.assertFalse(self.request(QUESTIONS, ADMIN)["questions"])
        for actor, expected, hidden in ((D, d_mark, e_mark), (E, e_mark, d_mark)):
            page = self.request(QUESTIONS, actor)
            self.assertEqual([q["question"] for q in page["questions"]], [expected])
            self.assertNotIn(hidden, json.dumps(page))
        self.request(QUESTIONS + "?after=" + d["question_id"], E, status=410)
        for actor in (E, ADMIN):
            self.request(d_path + "/cases", actor, status=404)
            self.confirmed(d_path + "/answer", actor, REVIEW, "not-expert", status=404)
        self.assertEqual(self.request(d_path + "/cases", D), {"cases": []})
        self.assertEqual(self.request(d_path + "/cases", EXPERT)["cases"], [release()["case"]])
        self.request(d_path + "/answer", EXPERT, REVIEW, "unconfirmed", status=403)
        self.request(d_path + "/answer", EXPERT, REVIEW, "wrong", owner="owner-" + D, status=403)
        for invalid in ({"reviewed": True}, {**REVIEW, "reviewed": False}, {**REVIEW, "body": d_mark},
                        {**REVIEW, "evidence": release()["basis"]}, {**REVIEW, "to": E}):
            self.confirmed(d_path + "/answer", EXPERT, invalid, "invalid", status=400)
        receipt = self.confirmed(d_path + "/answer", EXPERT, REVIEW, "review")
        self.assertEqual(receipt, self.confirmed(d_path + "/answer", EXPERT, REVIEW, "review"))
        self.confirmed(d_path + "/answer", EXPERT, DEFER, "change", status=409)
        d_read = self.request(QUESTIONS, D)["questions"][0]
        self.assertEqual(d_read["answer"], release()["case"])
        self.assertEqual(self.request(d_path + "/cases", D)["cases"], [d_read["answer"]])
        self.assertIsNone(self.request(QUESTIONS, E)["questions"][0]["answer"])
        for forbidden in (self.marker, "core-12", "armory/pd", "triage-internal", FIRST, e_mark):
            self.assertNotIn(forbidden, json.dumps(d_read))
        follow = {**self.question(exposure, "如何验证？"), "reply_to": d["question_id"]}
        self.request(QUESTIONS, E, follow, "cross-thread", status=404)
        self.assertEqual(self.request(QUESTIONS, D, follow, "follow")["thread_id"], d["thread_id"])
        # The answer is already on screen for review when the expert stops.
        self.assertTrue(self.request(e_path + "/cases", EXPERT)["cases"])
        self.confirmed(EXPOSURE + "/" + exposure, ADMIN, key="wrong", method="DELETE", status=404)
        self.confirmed(EXPOSURE + "/" + exposure, EXPERT, key="stop", method="DELETE")
        self.confirmed(e_path + "/answer", EXPERT, REVIEW, "late", status=404)
        self.confirmed(d_path + "/answer", EXPERT, REVIEW, "review", status=404)
        self.request(QUESTIONS, D, d_ask, "ask", status=404)
        self.request(d_path + "/cases", D, status=404)
        fresh = self.confirmed(EXPOSURE, EXPERT, opening, "reopen")
        self.assertNotEqual(fresh["exposure_id"], exposure)
        for actor in (D, E, EXPERT):
            self.assertFalse(self.request(QUESTIONS, actor)["questions"])
        self.assertEqual(self.request(EXPERTS, D)["experts"][0]["remaining"], opening["quota"] - 2)
        self.assertEqual(self.sql("SELECT count(*) FROM messages"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "0")
        records = self.sql("SELECT row_to_json(t) FROM action_receipts t; SELECT row_to_json(t) FROM audit_events t;")
        records += (self.lab.root / "service.log").read_text()
        self.assertFalse(any(x in records for x in (self.marker, d_mark, e_mark, *self.lab.tokens.values())))

    def test_case_validation_joint_acl_and_unsupported_version(self):
        self.confirmed(RELEASES, SOURCE, release(), "missing", status=404)
        self.publish_basis()
        doc = release()
        self.request(RELEASES, SOURCE, doc, "missing-owner", status=403)
        self.confirmed(CORE + "/triage/releases", EXPERT, doc, "cross", status=404)
        self.sql("UPDATE source_catalog SET owner_id='user-a' WHERE source_id='triage-internal'")
        self.confirmed(RELEASES, SOURCE, doc, "not-source-owner", status=404)
        self.sql("UPDATE source_catalog SET owner_id='case-owner' WHERE source_id='triage-internal'")
        for change in ({"customer_id": self.marker}, {"steps": []}, {"fix": "未经证实的建议"},
                       {"maintainer": "/private/path"}, {"cause": self.marker},
                       {"evidence": {**PIN, "asset_id": "core-12"}}):
            self.confirmed(RELEASES, SOURCE, {**doc, "case": {**doc["case"], **change}}, "invalid", status=400)
        self.confirmed(RELEASES, SOURCE, {**doc, "approved": False}, "invalid", status=400)
        self.confirmed(RELEASES, SOURCE, {**doc, "readers": [EXPERT, "route-a"]}, "cross", status=404)
        doc["readers"] = [EXPERT, D]
        published = self.confirmed(RELEASES, SOURCE, doc, "approve")
        self.assertEqual(self.confirmed(RELEASES, SOURCE, doc, "approve"), published)
        other = release()
        other["case"]["evidence"]["asset_id"] = "not-for-expert"
        other["readers"] = [D, E]
        self.confirmed(RELEASES, SOURCE, other, "other")
        _, exposure = self.enable()
        for actor, version in ((E, "v4.2"), (D, "v3")):
            q = self.request(QUESTIONS, actor, self.question(exposure, version=version), "ask")
            path = f"{QUESTIONS}/{q['question_id']}"
            self.assertFalse(self.request(path + "/cases", EXPERT)["cases"])
            self.confirmed(path + "/answer", EXPERT, REVIEW, "ineligible", status=404)
            self.confirmed(path + "/answer", EXPERT, DEFER, "defer")
            result, = self.request(QUESTIONS, actor)["questions"]
            self.assertEqual(result["status"], "needs_review")
            self.assertIsNone(result["answer"])
        q = self.request(QUESTIONS, D, self.question(exposure), "supported")
        path = f"{QUESTIONS}/{q['question_id']}"
        self.assertEqual(self.request(path + "/cases", EXPERT)["cases"], [doc["case"]])
        self.sql("UPDATE source_catalog SET online=false WHERE source_id='triage-internal'")
        self.assertFalse(self.request(path + "/cases", EXPERT)["cases"])
        self.sql("UPDATE source_catalog SET online=true WHERE source_id='triage-internal'")
        self.confirmed(RELEASES + "/" + published["release_id"], SOURCE, key="retire", method="DELETE")
        self.assertFalse(self.request(path + "/cases", EXPERT)["cases"])
        self.confirmed(path + "/answer", EXPERT, REVIEW, "retired", status=404)
        self.confirmed(RELEASES, SOURCE, doc, "approve", status=404)

    def test_explicit_deferral_does_not_depend_on_the_case_catalog(self):
        _, exposure = self.enable()
        question = self.request(QUESTIONS, D, self.question(exposure), "ask")["question_id"]
        answer = f"{QUESTIONS}/{question}/answer"
        # Simulate an unavailable case projection in this disposable lab.
        # An evidence-backed answer must fail, never silently become a deferral.
        self.sql("REVOKE SELECT ON eligible_expert_cases FROM ant_proxy")
        self.confirmed(answer, EXPERT, REVIEW, "review", status=503)
        self.assertEqual(self.sql("SELECT count(*) FROM expert_questions WHERE reviewed_at IS NOT NULL"), "0")
        self.request(answer, EXPERT, DEFER, "defer", status=403)
        self.confirmed(answer, E, DEFER, "defer", status=404)
        for _ in range(2):
            self.assertEqual(self.confirmed(answer, EXPERT, DEFER, "defer"),
                             {"status": "needs_review", "question_id": question})
        self.assertEqual(self.sql("SELECT reviewed_at IS NOT NULL,release_id IS NULL FROM expert_questions"), "t|t")
        self.assertEqual(self.sql("SELECT count(*) FROM audit_events WHERE operation='answer_expert'"), "1")
        self.confirmed(EXPOSURE + "/" + exposure, EXPERT, key="stop", method="DELETE")
        self.confirmed(answer, EXPERT, DEFER, "defer", status=404)

    def test_correction_pauses_publication_and_does_not_rewrite_old_answers(self):
        self.publish_basis()
        self.confirmed(RELEASES, SOURCE, release(), "publish")
        _, exposure = self.enable()
        q1 = self.request(QUESTIONS, D, self.question(exposure), "ask")
        q2 = self.request(QUESTIONS, E, self.question(exposure), "ask")
        answered, pending = (f"{QUESTIONS}/{q['question_id']}" for q in (q1, q2))
        self.confirmed(answered + "/answer", EXPERT, REVIEW, "answer")
        self.assertTrue(self.request(pending + "/cases", EXPERT)["cases"])
        self.publish_basis(SECOND)
        self.assertEqual(self.request(answered + "/cases", D)["cases"], [])
        self.assertEqual(self.request(pending + "/cases", EXPERT)["cases"], [])
        self.confirmed(answered + "/answer", EXPERT, REVIEW, "answer", status=404)
        self.confirmed(pending + "/answer", EXPERT, REVIEW, "stale", status=404)
        self.confirmed(RELEASES, SOURCE, release(), "publish", status=404)
        self.confirmed(RELEASES, SOURCE, release(SECOND), "reuse", status=409)
        updated = release(SECOND, "public-2")
        updated["case"].update(cause_status="verified", fix="排除预热后再比较")
        self.confirmed(RELEASES, SOURCE, updated, "replacement")
        old, = self.request(QUESTIONS, D)["questions"]
        self.assertEqual(old["status"], "withdrawn")
        self.assertIsNone(old["answer"])
        self.confirmed(pending + "/answer", EXPERT,
                       {"reviewed": True, "evidence": updated["case"]["evidence"]}, "second")
        self.assertEqual(self.request(pending + "/cases", E)["cases"], [updated["case"]])
        self.confirmed(CORE + "/sources/triage-internal", SOURCE, key="stop", method="DELETE")
        self.assertFalse(self.request(pending + "/cases", E)["cases"])
        self.assertIsNone(self.request(QUESTIONS, E)["questions"][0]["answer"])

    def test_rejoin_expiry_and_no_implicit_restoration(self):
        opening, exposure = self.enable()
        d = self.request(QUESTIONS, D, self.question(exposure), "ask")
        self.sql("""
            INSERT INTO revocation_log (workspace_id,kind,subject_id,group_id,policy_rev,request_id)
            SELECT workspace_id,'binding',view_id,group_id,2,gen_random_uuid() FROM group_agents
              WHERE workspace_id='lab' AND group_id='fde-support' AND agent_id='fde-d';
        """)
        self.request(QUESTIONS, D, status=401)
        self.confirmed(f"{QUESTIONS}/{d['question_id']}/answer", EXPERT, DEFER, "gone", status=404)
        self.sql("""
            UPDATE group_agents SET active=false WHERE workspace_id='lab' AND group_id='fde-support'
                AND agent_id='fde-d';
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
                VALUES ('lab','fde-support','fde-d',2,'fde-d');
        """)
        self.lab.session("new-d", D, group="fde-support", epoch=2)
        self.assertFalse(self.request(EXPERTS, "new-d")["experts"])
        self.assertFalse(self.request(QUESTIONS, "new-d")["questions"])
        self.request(QUESTIONS, "new-d", self.question(exposure), "new", status=404)
        self.confirmed(EXPOSURE, EXPERT, opening, "open", status=403)
        self.assertTrue(self.request(EXPERTS, E)["experts"])
        e = self.request(QUESTIONS, E, self.question(exposure), "ask")
        self.sql("UPDATE expert_exposures SET expires_at=now()-interval '1 second'")
        self.assertFalse(self.request(EXPERTS, E)["experts"])
        self.confirmed(f"{QUESTIONS}/{e['question_id']}/answer", EXPERT, DEFER, "expired", status=404)
        self.sql("UPDATE expert_policies SET expires_at=now()-interval '1 second'")
        self.assertFalse(self.confirmed(POLICIES, EXPERT)["policies"])
        self.confirmed(EXPOSURE, EXPERT, {**opening, "requesters": [E]}, "new", status=404)
