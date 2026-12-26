"""D04/09/14/16/19: actual PG, separate processes and the Rust Collector."""

from contextlib import closing
from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json

from knowledge_fixture import METHODS, REPORTS, SEARCH, SOURCES, Source, asset, ref
from test_service import GROUP, INBOX, RESOLVE, SEND, SEND_TARGET, LabCase, message


class Knowledge(LabCase):
    def search(self, text, actor="cache-b", **scope):
        return self.request(SEARCH, actor, {"query": text, **scope}, "find")

    def test_follow_is_opt_in_git_only_and_never_an_upload_grant(self):
        _, port = self.lab.ingest()
        summary = Source(self, REPORTS, port)
        summary.write(SOURCES, {**summary.binding, "follow_changes": True}, status=400)
        summary.site("/tracked", method="GET", status=404)
        git = Source(self, METHODS, port)
        git.publish()
        git.site("/tracked", method="GET", status=404)
        self.assertEqual(git.collect("reconcile", expect=1)["error"], "ingest_rejected")
        self.assertEqual(self.sql("SELECT count(*) FROM source_previews"), "1")

    def test_ordinary_site_cannot_propose_the_reserved_internal_case(self):
        _, port = self.lab.ingest()
        git = Source(self, METHODS, port)
        git.write(SOURCES, git.binding)
        job = git.write(SOURCES + "/preview", {"source_id": METHODS})
        lease = git.site("/previews/claim")
        manifest = {"source_revision": "a" * 40, "selected": [{
            "asset_id": "method.core-12", "locator": "armory/pd/core-12.md",
            "kind": "method", "digest": "b" * 64, "size_bytes": 512,
        }]}
        digest = sha256(json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        git.site(f"/previews/{job['preview_id']}/manifest",
                 {**manifest, "manifest_digest": digest, "lease_epoch": lease["lease_epoch"]}, status=400)
        self.assertEqual(self.sql("SELECT count(*) FROM source_previews WHERE selected IS NOT NULL"), "0")

    def test_follow_git_previews_only_deduplicate_and_retire_deleted_pins(self):
        _, port = self.lab.ingest()
        git = Source(self, METHODS, port, stage="initial")
        git.binding["follow_changes"] = True
        initial = git.publish()
        self.assertEqual(git.collect("reconcile")["state"], "unchanged")
        previous = git.site("/tracked", method="GET")
        self.assertEqual(previous["base_revision"], initial)
        git.move("revised")
        revision = git.history["revised"]["commit"]
        self.assertEqual(git.collect("reconcile", 1, args=("--event", initial))["error"], "revision_changed")
        self.assertEqual(git.collect("reconcile", 1, args=("--select", "negative"))["error"], "permission_denied")
        with ThreadPoolExecutor(max_workers=2) as pool:
            futures = [pool.submit(git.collect, "reconcile", args=("--event", revision)) for _ in range(2)]
            first, again = [f.result() for f in futures]
        self.assertEqual(first, again)
        self.assertEqual(first["state"], "pending_review")
        self.assertEqual(self.sql("SELECT count(*) FROM source_previews"), "2")
        self.assertEqual(self.request(SOURCES)["sources"][0]["pending_preview"], first["preview_id"])
        self.assertNotIn("pending_preview", self.request(SOURCES, "cache-b")["sources"][0])
        view = self.request(git.url + "/previews/" + first["preview_id"], owner=git.owner)
        self.assertEqual(view["source_revision"], revision)
        payload = {k: view[k] for k in ("selected", "source_revision", "manifest_digest")}
        payload.update({k: previous[k] for k in ("binding_id", "base_revision")})
        for _ in range(2):
            ack = git.site("/changes", payload, key="same-push")
            self.assertEqual(ack, {"preview_id": first["preview_id"]})
        git.site("/changes", {**payload, "base_revision": revision}, status=409)
        self.assertEqual(git.collect("upload")["state"], "idle")
        self.assertFalse(self.search("request sets")["hits"])
        self.assertEqual(git.site("/tracked", method="GET")["base_revision"], initial)
        git.approval.update(ack, manifest_digest=first["manifest_digest"])
        git.approve()
        self.assertEqual(git.collect("upload")["state"], "staged")
        git.wait()
        git.site("/changes", payload, key="same-push", status=409)
        self.assertEqual(git.site("/tracked", method="GET")["base_revision"], revision)
        git.move("initial")
        self.assertEqual(git.collect("reconcile", 1)["error"], "revision_changed")
        pinned = ref(self.search("request sets")["hits"][0])
        self.request(SEND, data={**message(), "asset_refs": [pinned]}, key="retire", status=201)
        git.move("deleted")
        deletion = git.collect("reconcile")
        self.assertEqual(deletion["state"], "pending_review")
        self.assertEqual(self.sql("SELECT asset_id FROM source_retirements"), "method")
        self.request(asset(pinned), status=404)
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])
        self.assertTrue(self.search("cannot establish")["hits"])
        self.assertEqual(git.site("/tracked", method="GET")["base_revision"], revision)
        git.write(git.url, None, method="DELETE")
        git.site("/tracked", method="GET", status=404)
        git.site("/changes", payload, status=404)

    def test_publish_git_replacement_and_unload(self):
        _, port = self.lab.ingest()
        git = Source(self, METHODS, port, stage="initial")
        self.assertEqual(git.publish(), git.history["initial"]["commit"])
        earlier = ref(self.search("Align the measurement")["hits"][0])
        self.assertEqual(self.request(asset(earlier))["locator"], "armory/pd/window.md")
        git.move("revised")
        git.preview(False)
        self.assertEqual(self.request(asset(earlier))["version"], earlier["version"])
        git.approve()
        self.assertEqual(git.collect("upload")["uploaded"], 3)
        git.wait()
        self.request(asset(earlier), status=404)
        new = self.search("request sets")["hits"][0]
        self.assertEqual(new["locator"], "armory/pd/alignment.md")
        self.assertEqual(new["version"], git.history["revised"]["commit"])
        self.assertEqual(self.search("cannot establish")["hits"][0]["kind"], "counterexample")
        self.assertEqual(self.search("allowed-tools")["hits"][0]["kind"], "skill")
        self.assertFalse(self.search("out-of-scope")["hits"])
        self.assertFalse(self.search("request sets", "review-c")["hits"])
        self.request(asset(new), "other-workspace", status=404)
        git.move("deleted")
        git.publish(False)
        self.request(asset(new), status=404)
        self.assertFalse(self.search("request sets")["hits"])
        self.assertEqual(self.sql("SELECT count(*) FROM published_versions"), "3")
        git.write(git.url, None, method="DELETE")
        self.assertFalse(self.request(SOURCES)["sources"])
        self.assertFalse(self.search("cannot establish")["hits"])
        self.wait_sql("SELECT count(*) FROM source_objects", "0")

    def test_approved_summary_and_inherited_source_have_distinct_failure_modes(self):
        _, port = self.lab.ingest()
        git = Source(self, METHODS, port)
        git.publish()
        svc = Source(self, REPORTS, port)
        self.assertEqual(svc.publish(), "ev-12:r5")
        self.assertFalse(self.search("denominator")["hits"])
        reports = self.search("denominator", task_id="t-42")["hits"]
        self.assertEqual({h["asset_id"] for h in reports}, {"full", "steady"})
        self.request(asset(reports[0]), status=404)
        self.request(asset(reports[0], "t-42"), "review-c", status=404)
        pin = ref(self.search("Align the measurement")["hits"][0])
        self.request(SEND, data={**message(), "asset_refs": [ref(reports[0])]}, key="not-task", status=404)
        self.request(SEND, data={**message("review-c"), "asset_refs": [pin]}, key="wrong", status=404)
        sent = {**message(), "task_id": "t-42", "asset_refs": [pin, ref(reports[0])]}
        answer = self.request(SEND, data=sent, key="ok", status=201)
        self.assertEqual(self.request(SEND, data=sent, key="ok", status=201), answer)
        self.request(SEND, data={**sent, "asset_refs": [pin]}, key="ok", status=409)
        self.assertEqual(len(self.request(INBOX, "cache-b")["deliveries"]), 1)
        self.sql("UPDATE source_catalog SET online=false")
        self.assertFalse(self.search("Align the measurement")["hits"])
        self.assertTrue(self.search("Align the measurement")["degraded"])
        self.request(asset(pin), status=404)
        self.assertIn("unverified", self.request(asset(reports[0], "t-42"))["body"])
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])
        resume = self.request(GROUP + "/context/bootstrap", "cache-b", {"task_id": "t-42"}, "resume")
        self.assertFalse(resume["knowledge_available"])
        self.assertEqual((resume["unread"], resume["pending"], resume["event_cursor"]), (0, 0, None))
        self.assertEqual(resume["task"]["task_id"], "t-42")
        self.sql("UPDATE source_catalog SET online=true,granted_agents=ARRAY['route-a']")
        self.request(asset(pin))
        self.request(asset(pin), "cache-b", status=404)
        self.request(RESOLVE, data=SEND_TARGET, key="ok", status=404)
        self.request(SEND, "cache-b", {**message("route-a"), "reply_to": answer["message_id"]},
                     "lost-access", status=404)
        self.sql("UPDATE source_runs SET expires_at=now()")
        self.request(asset(reports[0], "t-42"), "cache-b", status=404)
        self.wait_sql("SELECT count(*) FROM source_objects", "0")

    def test_stale_preview_mutation_and_source_revision_fence(self):
        _, port = self.lab.ingest()
        src = Source(self, METHODS, port)
        src.preview()
        data = src.approval
        src.write(src.url + "/approvals", {**data, "readers": ["route-a"]}, status=412)
        src.write(src.url + "/approvals", {**data, "manifest_digest": "a"*64}, status=412)
        self.request(src.url + "/approvals", "route-a", data, "agent-only", status=403)
        self.request(src.url + "/approvals", "route-a", data, "other-person",
                     owner=self.lab.owner("b"), status=403)
        self.assertEqual(src.collect("upload")["state"], "idle")
        self.sql("UPDATE collaboration_groups SET policy_rev=policy_rev+1")
        src.write(src.url + "/approvals", data, status=412)
        self.assertEqual(self.sql("SELECT count(*) FROM job_runs"), "0")
        src.preview(False)
        src.approve()
        src.move("deleted")
        self.assertEqual(src.collect("upload", expect=1)["error"], "revision_changed")
        self.assertEqual(src.wait("failed")["last_failure"], "revision_changed")
        self.assertEqual(self.sql("SELECT count(*) FROM source_objects"), "0")

    def test_inflight_search_rechecks_after_wait_and_acl_regrant_does_not_revive_it(self):
        _, port = self.lab.ingest()
        source = Source(self, METHODS, port)
        source.publish()
        pin = ref(self.search("Align the measurement")["hits"][0])
        self.assert_inflight_revoked(
            "UPDATE source_catalog SET granted_agents=ARRAY['route-a'] WHERE source_id='git-methods'",
            "FOR SHARE OF c,b", SEARCH, "cache-b", {"query": "Align the measurement"}, "find",
        )
        self.sql("UPDATE source_catalog SET granted_agents=ARRAY['route-a','cache-b'] WHERE source_id='git-methods'")
        self.assertEqual(self.sql("SELECT agent_id FROM source_reader_revocations"), "cache-b")
        self.request(asset(pin), "cache-b", status=404)
        self.assertFalse(self.search("Align the measurement")["hits"])
        self.request(asset(pin))
        self.sql("UPDATE source_catalog SET granted_agents='{}' WHERE source_id='git-methods'")
        self.wait_sql("SELECT count(*) FROM source_objects", "0")
        self.request(asset(pin), status=404)

    def test_staged_upload_is_cancelled_if_approval_is_no_longer_valid(self):
        _, port = self.lab.ingest(ANTCOLONY_INDEX_OFF="1")
        source = Source(self, METHODS, port)
        source.preview()
        source.approve()
        self.assertEqual(source.collect("upload")["state"], "staged")
        self.sql("UPDATE source_catalog SET granted_agents=ARRAY['route-a'] WHERE source_id='git-methods'")
        self.lab.ingest()
        source.wait("cancelled")
        self.wait_sql("SELECT count(*) FROM source_objects", "0")
        self.assertEqual(self.sql("SELECT count(*) FROM published_versions"), "0")
        self.assertFalse(self.search("Align the measurement", "route-a")["hits"])

    def test_slow_site_body_does_not_hold_an_authorization_lock(self):
        _, port = self.lab.ingest(ANTCOLONY_INDEX_OFF="1")
        source = Source(self, REPORTS, port)
        source.preview()
        source.approve()
        claim = source.site("/runs/claim")
        request = json.dumps(source.batch(claim["lease_epoch"])).encode()
        with closing(self.open_request("/ingest/v1" + source.run_path + "/batches",
                                      f"site-{REPORTS}-pd-routing", key="delayed", method="POST",
                                      port=port, headers={"Content-Length": str(len(request))})) as conn:
            conn.send(request[:1])
            self.sql("SET lock_timeout='1s'; UPDATE site_keys SET revoked_at=clock_timestamp()")
            conn.send(request[1:])
            with conn.getresponse() as res:
                self.assertEqual(res.status, 401)
        self.assertEqual(self.sql("SELECT count(*) FROM source_objects"), "0")

    def test_disjoint_identities_resume_holes_and_cancel_before_activation(self):
        _, port = self.lab.ingest(ANTCOLONY_INDEX_OFF="1")
        src = Source(self, REPORTS, port)
        wrong_site = self.lab.site(METHODS)
        src.site("/capabilities", method="GET", token=self.lab.tokens["route-a"], status=401)
        self.request("/ant/v1/me/session", f"site-{REPORTS}-pd-routing", status=401)
        self.request("/ant/v1/capabilities", None, port=port, status=404)
        src.preview()
        self.assertEqual(self.sql("SELECT count(*) FROM source_objects"), "0")
        src.approve()
        src.site("/runs/claim", token=wrong_site, status=204)
        src.site(src.run_path, token=wrong_site, method="GET", status=404)
        claim = src.site("/runs/claim", key="worker")
        self.assertEqual(src.site("/runs/claim", key="worker"), claim)
        epoch = claim["lease_epoch"]
        for _ in range(2):
            src.site("/runs/claim", key="no-work", status=204)
        renew = {"lease_epoch": epoch}
        renewed = src.site(src.run_path + "/renew", renew, key="renew")
        self.assertEqual(src.site(src.run_path + "/renew", renew, key="renew"), renewed)
        batch = src.batch(epoch, 1)
        url = src.run_path + "/batches"
        src.site(url, {**batch, "digest": "0"*64}, status=409)
        self.assertEqual(src.site(url, batch), src.site(url, batch))
        src.site(src.run_path + "/complete", {"batch_count": 2, "lease_epoch": epoch,
                 "manifest_digest": claim["manifest_digest"]}, status=409)
        self.assertEqual(src.site(src.run_path, method="GET")["missing"], [0])
        self.sql("UPDATE job_runs SET lease_until=clock_timestamp()-interval '1 second'")
        src.site(src.run_path + "/renew", renew, key="renew", status=409)
        src.site(url, batch, status=409)
        result = src.collect("upload")
        self.assertEqual((result["uploaded"], result["resumed"]), (1, 1))
        self.assertEqual(src.progress()["state"], "staged")
        self.assertFalse(self.search("denominator", task_id="t-42")["hits"])
        src.write(src.url + src.run_path + "/cancel", {})
        self.assertEqual(src.progress()["state"], "cancelled")
        src.site(url, batch, status=404)
        self.lab.ingest()
        self.wait_sql("SELECT count(*) FROM source_objects", "0")
        self.assertEqual(self.sql("SELECT count(*) FROM published_versions"), "0")
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_ingest','messages','SELECT'),
                   has_table_privilege('ant_ingest','owner_logins','SELECT'),
                   has_table_privilege('ant_proxy','site_keys','SELECT'),
                   has_table_privilege('ant_proxy','source_objects','INSERT'),
                   has_table_privilege('ant_worker','source_objects','SELECT')
        """), "f|f|f|f|f")
