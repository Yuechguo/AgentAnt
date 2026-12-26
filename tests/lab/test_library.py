"""E04/E05 with disposable loopback identities, catalog and synthetic markers only."""

from base64 import b64encode
from hashlib import sha256
import json
from uuid import uuid4

from test_service import GROUP, INBOX, SEND, LabCase, message
from tests.isolation.oracle import Run


MEMORIES = "/ant/v1/me/memories"
DRAFTS = GROUP + "/assets/drafts"
REVIEWS = GROUP + "/reviews"
BINDINGS = GROUP + "/agents/cache-b/bindings"
INSTALL = BINDINGS + "/install"
TASK = {"task_id": "t-42"}
READERS = ["route-a", "cache-b"]


def revision(item):
    return {k: item[k] for k in ("asset_id", "version")}


def packet(item):
    return REVIEWS + f"/{item['asset_id']}/versions/{item['version']}"


def asset(item):
    return GROUP + f"/assets/{item['asset_id']}/versions/{item['version']}"


def pin(item):
    return {"asset": {"source_id": "library", **revision(item)}, "digest": item["digest"]}


class Library(LabCase):
    def setUp(self):
        super().setUp()
        self.a, self.b, self.c = [self.lab.owner(p) for p in ("a", "b", "c")]
        self.probe = Run()
        self.skill = {
            "kind": "skill", "name": "Window", "trigger": "Compare samples",
            "body": self.probe.sample("private_message"),
            "verification": "Check identical intervals.", "counterexample": "Different samples.",
            "audience": READERS, "reviewer": "cache-b", "allow_bind": True, "allow_install": True,
            "resources": [{"path": "limits.txt", "body": "仅对比同一时间窗口。"}],
        }

    def draft(self, status=200, key=None, **changes):
        return self.request(DRAFTS, data={**self.skill, **changes}, key=key or uuid4().hex,
                            owner=self.a, status=status)

    def decide(self, item, action, actor="route-a", status=200, key=None, **extra):
        owner = {"route-a": self.a, "cache-b": self.b, "review-c": self.c}[actor]
        body = {**revision(item), "action": action, **extra}
        return self.request(REVIEWS, actor, body, key or uuid4().hex, owner=owner, status=status)

    def submit(self, item):
        self.decide(item, "submit")
        return self.request(packet(item), "cache-b", owner=self.b)

    def publish(self, **changes):
        item = self.submit(self.draft(**changes))
        self.decide(item, "approve", "cache-b", review_digest=item["review_digest"])
        return item

    def bind(self, item, action="bind", *, key=None, status=200):
        data = {"action": action, **pin(item)}
        if action in ("lock", "unlock"):
            data.update(TASK)
        return self.request(BINDINGS, "cache-b", data, key or uuid4().hex,
                            method="PUT", owner=self.b, status=status)

    def install(self, item, status=200, **changes):
        return self.request(INSTALL, "cache-b", {**TASK, **pin(item), **changes},
                            "explicit-download", owner=self.b, status=status)

    def bootstrap(self):
        data = self.request(GROUP + "/context/bootstrap", "cache-b", TASK, "resume")
        self.probe.check("cache-b", "bootstrap", data)
        return data["skills"]

    def test_owner_only_memory_and_forgetting_derivatives(self):
        secret = self.probe.sample("raw_report")
        body = {"body": secret}
        self.request(MEMORIES, data=body, key="note", status=403)
        self.request(MEMORIES, data=body, key="note", owner=self.b, status=403)
        self.request(MEMORIES, data={**body, "scope": "team"}, key="no", owner=self.a, status=400)
        note = self.request(MEMORIES, data=body, key="note", owner=self.a)
        self.assertEqual(note, self.request(MEMORIES, data={**body, "scope": "private"},
                                            key="note", owner=self.a))
        self.request(MEMORIES, data={"body": "changed"}, key="note", owner=self.a, status=409)
        path = MEMORIES + "/" + note["id"]
        ref = {"id": note["id"], "version": 1}
        self.assertEqual(self.request(MEMORIES, owner=self.a)["memories"], [ref])
        self.assertTrue(self.request(path, owner=self.a)["body"] == secret)
        for actor, owner in [("isolated", self.a), ("cache-b", self.b), ("review-c", self.c)]:
            self.request(path, actor, owner=owner, status=404)
            self.assertFalse(self.request(MEMORIES, actor, owner=owner)["memories"])
        self.request(DRAFTS, "cache-b", {**self.skill, "memory": ref, "reviewer": "route-a"},
                     "foreign", owner=self.b, status=404)
        item = self.publish(memory=ref)
        self.assertNotIn("memory", item["candidate"])
        self.probe.check("cache-b", "body", item, require="private_message")
        query = {"query": self.probe.marker("raw_report")}
        self.assertFalse(self.request(GROUP + "/knowledge/search", data=query, key="mine")["hits"])
        self.bind(item)
        self.bind(item, "lock", key="lock")
        self.probe.check("cache-b", "body", self.install(item), require="private_message")
        replacement = {"body": "Synthetic correction"}
        edit = dict(method="PATCH", data=replacement, owner=self.a, key="edit")
        self.request(path, **edit, status=412)
        self.request(path, **edit, headers={"If-Match": '"2"'}, status=412)
        updated = self.request(path, **edit, headers={"If-Match": '"1"'})
        self.assertEqual(updated["version"], 2)
        self.assertEqual(updated, self.request(path, **edit, headers={"If-Match": "1"}))
        self.request(path, method="PATCH", data=replacement, owner=self.a,
                     key="stale", headers={"If-Match": "1"}, status=412)
        self.draft(memory=ref, status=412)
        self.draft(asset_id=item["asset_id"], base_version="1", status=400)
        self.assertFalse(self.bootstrap())
        self.install(item, 404)
        self.bind(item, "lock", key="lock", status=404)
        self.request(asset(item) + "?source_id=library", "cache-b", status=404)
        ref["version"] = 2
        self.publish(asset_id=item["asset_id"], base_version="1", memory=ref)
        pending = self.submit(self.draft(memory=ref))
        delete = dict(method="DELETE", key="forget", owner=self.a, headers={"If-Match": '"2"'})
        result = self.request(path, **delete)
        self.assertEqual(result["status"], "forgotten")
        self.assertEqual(result, self.request(path, **delete))
        self.request(path, owner=self.a, status=404)
        self.request(packet(pending), "cache-b", owner=self.b, status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM library_memories WHERE body IS NOT NULL"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM library_versions WHERE document IS NOT NULL"), "0")
        self.assertEqual(self.sql("""SELECT has_column_privilege('ant_worker','library_memories','body','SELECT'),
                                has_column_privilege('ant_ingest','library_versions','document','SELECT')"""), "f|f")
        for table in ("action_receipts", "audit_events", "event_outbox"):
            self.probe.check("route-a", table, self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        self.probe.check("route-a", "log", (self.lab.root / "service.log").read_bytes())

    def test_private_draft_independent_decision_and_reader_filter(self):
        self.draft(reviewer="route-a", status=403)
        item = self.draft(key="draft")
        self.assertEqual(item, self.draft(key="draft"))
        self.assertEqual(self.request(packet(item), owner=self.a)["status"], "draft")
        self.assertFalse(self.request(REVIEWS, "cache-b", owner=self.b)["reviews"])
        self.request(packet(item), "cache-b", owner=self.b, status=404)
        self.request(asset(item) + "?source_id=library", status=404)
        review = self.submit(item)
        self.assertEqual(len(self.request(REVIEWS, "cache-b", owner=self.b)["reviews"]), 1)
        self.request(packet(item), "review-c", owner=self.c, status=404)
        decision = {"review_digest": review["review_digest"]}
        self.decide(item, "approve", status=403, **decision)
        self.decide(item, "approve", "review-c", 404, **decision)
        self.decide(item, "approve", "cache-b", 412, review_digest="0" * 64)
        rejected = self.decide(item, "reject", "cache-b", key="no", **decision)
        self.assertEqual(rejected, self.decide(item, "reject", "cache-b", key="no", **decision))
        self.decide(item, "approve", "cache-b", 409, **decision)
        self.assertFalse(self.request(REVIEWS, "cache-b", owner=self.b)["reviews"])
        self.request(asset(item) + "?source_id=library", "cache-b", status=404)
        accepted = self.publish()
        self.decide(accepted, "recommend", "cache-b", 403)
        self.decide(accepted, "recommend")
        query = {"query": self.probe.marker("private_message"), "source_id": "library"}
        results = self.request(GROUP + "/knowledge/search", "cache-b", query, "search")
        self.assertEqual([revision(row) for row in results["hits"]], [revision(accepted)])
        for agent in ("review-c", "other-workspace"):
            self.assertFalse(self.request(GROUP + "/knowledge/search", agent, query, "search")["hits"])
            self.request(asset(accepted) + "?source_id=library", agent, status=404)
        other = GROUP + "/agents/review-c/bindings"
        self.assertEqual(self.request(other, "review-c"), {"skills": [], "recommended": []})
        self.request(other, "review-c", {**pin(accepted), "action": "bind"}, "denied",
                     method="PUT", owner=self.c, status=404)
        self.request(other + "?task_id=t-42", "review-c", status=404)
        self.request(BINDINGS, "route-a", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM readable_library"), "2")

    def test_locked_version_manifest_and_emergency_withdrawal(self):
        old = self.publish()
        self.decide(old, "recommend")
        listing = self.request(BINDINGS, "cache-b")
        self.assertFalse(listing["skills"])
        self.assertEqual(len(listing["recommended"]), 1)
        self.probe.check("cache-b", "directory", listing)
        self.request(BINDINGS, "cache-b", {**pin(old), "action": "bind"}, "no-owner",
                     method="PUT", status=403)
        self.bind({**old, "digest": "0" * 64}, status=412)
        self.bind(old, "lock", status=409)
        self.bind(old)
        self.assertFalse(self.bootstrap())
        self.install(old, 404)
        locked = self.bind(old, "lock", key="first-lock")
        self.assertEqual(locked, self.bind(old, "lock", key="first-lock"))
        active = self.request(BINDINGS + "?task_id=t-42", "cache-b")["skills"]
        self.assertEqual(active, listing["recommended"])
        self.assertEqual(self.bootstrap(), active)
        self.request(INSTALL, "cache-b", {**TASK, **pin(old)}, "no-owner", status=403)
        self.install(old, 400, execute=True)
        self.install(old, 400, path="/tmp")
        result = self.install(old)
        self.assertFalse(result["executable"])
        self.assertEqual([f["path"] for f in result["files"]], ["SKILL.md", "limits.txt"])
        self.assertEqual(result["files"][0]["sha256"], old["digest"])
        for file in result["files"]:
            self.assertEqual(file["sha256"], sha256(file["body"].encode()).hexdigest())
        new = self.publish(asset_id=old["asset_id"], base_version="1", body="Check again.",
                           resources=[], allow_install=False)
        self.draft(asset_id=old["asset_id"], base_version="1", status=412)
        delta = asset(new) + "/changes?from=1"
        changes = self.request(delta, "cache-b")
        self.assertEqual(changes["files_removed"], ["limits.txt"])
        self.assertEqual(changes["files_changed"], ["SKILL.md"])
        self.assertEqual(changes["permissions_removed"], ["allow_install"])
        self.request(delta, "review-c", status=404)
        self.bind(new)
        self.bind(new, "lock", status=409)
        self.assertEqual(self.bootstrap(), active)
        self.request(SEND, data={**message(), "asset_refs": [pin(old)["asset"]]}, key="cite", status=201)
        self.assertTrue(self.request(INBOX, "cache-b")["deliveries"])
        self.decide(old, "withdraw")
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])
        self.assertFalse(self.bootstrap())
        self.install(old, 404)
        self.request(delta, "cache-b", status=404)
        self.assertFalse(self.request(BINDINGS, "cache-b")["recommended"])
        self.bind(new, "lock")
        self.install(new, 403)
        self.bind(new, "unlock")
        self.bind(new, "lock")
        self.bind(new, "unbind")
        self.assertFalse(self.bootstrap())

    def test_reject_scripts_and_paths_before_reserving(self):
        for path in ("../bad.txt", "guide.sh", "guide.sh.txt", "guide/t.txt", "aux.txt",
                     "SKILL.md", ".secret", "bad\\name.txt", "/abs.txt", "C:name.txt"):
            self.draft(resources=[{"path": path, "body": "No."}], status=400)
        for value in ("#!/bin/sh", "```sh", "---\nhooks: run", "bash test", "hello\u202e"):
            self.draft(body=value, status=400)
            self.draft(resources=[{"path": "extra.txt", "body": value}], status=400)
        self.draft(resources=self.skill["resources"] * 2, status=400)
        self.draft(allow_bind=False, status=400)
        self.draft(execute=True, status=400)
        self.draft(audience=["route-a", "review-c"], status=400)
        self.draft(dependencies=[{"source_id": "library", "asset_id": "a", "version": "1"}], status=400)
        self.assertEqual(self.sql("SELECT count(*) FROM library_versions"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='draft_asset'"), "0")
        card = self.publish(kind="method", trigger="", resources=[], allow_bind=False, allow_install=False)
        self.bind(card, status=404)
        self.request(asset(card) + "?source_id=library", "cache-b")

    def import_method(self):
        """A real synthetic publication using the isolated site listener, no source-table edits."""
        self.lab.site("git-methods")
        _, port = self.lab.ingest()

        def site(path, data=None, status=200):
            conn = self.open_request("/ingest/v1/" + path, "site-git-methods-pd-routing",
                                     data, uuid4().hex, port=port, method="POST")
            try:
                with conn.getresponse() as res:
                    self.assertEqual(res.status, status, path)
                    raw = res.read()
                    return json.loads(raw) if raw else None
            finally:
                conn.close()

        sources = GROUP + "/sources"
        self.request(sources, data={"source_id": "git-methods", "readers": READERS},
                     key="register", owner=self.a)
        self.request(sources + "/preview", data={"source_id": "git-methods"}, key="preview", owner=self.a)
        claim = site("previews/claim")
        body = b"Check the synthetic comparison interval."
        digest = sha256(body).hexdigest()
        manifest = {"source_revision": "1" * 40, "selected": [{
            "asset_id": "window", "kind": "method", "locator": "armory/pd/window.md",
            "digest": digest, "size_bytes": len(body),
        }]}
        seal = sha256(json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        site(f"previews/{claim['preview_id']}/manifest", {
            **manifest, "lease_epoch": claim["lease_epoch"], "manifest_digest": seal,
        }, 204)
        self.request(sources + "/git-methods/approvals", owner=self.a, key="approve", data={
            "preview_id": claim["preview_id"], "manifest_digest": seal, "readers": READERS, "ttl_seconds": 600,
        })
        upload = site("runs/claim")
        path = f"runs/{upload['run_id']}/"
        site(path + "batches", {"lease_epoch": upload["lease_epoch"], "digest": digest,
                                "batch_no": 0, "content": b64encode(body).decode()})
        site(path + "complete", {"lease_epoch": upload["lease_epoch"],
                                 "manifest_digest": seal, "batch_count": 1}, 202)
        self.wait_sql("SELECT count(*) FROM readable_assets WHERE asset_id='window'", "2")
        return {"source_id": "git-methods", "asset_id": "window", "version": manifest["source_revision"]}

    def test_every_reader_and_exact_import_run_are_required(self):
        dependency = self.import_method()
        self.draft(dependencies=[dependency], status=400)  # a read grant cannot allow_install
        fields = {"dependencies": [dependency], "allow_install": False}
        self.draft(**fields, audience=[*READERS, "review-c"], status=404)
        item = self.publish(**fields)
        self.draft(asset_id=item["asset_id"], base_version="1", status=400)
        self.bind(item)
        self.bind(item, "lock")
        self.assertEqual(len(self.bootstrap()), 1)
        self.install(item, 403)
        pending = self.submit(self.draft(**fields))
        # Corrupt only our own isolated pins, never the imported run or upstream ACL.
        for change in ("UPDATE library_evidence SET source_run_id=gen_random_uuid()",
                       "UPDATE library_readers SET agent_id='review-c' WHERE agent_id='route-a'",
                       "UPDATE library_versions SET expires_at=now()-interval '1 minute'"):
            self.assertEqual(self.sql(f"BEGIN; {change}; SELECT count(*) FROM readable_library; ROLLBACK;"), "0")
        self.assertEqual(self.sql("""BEGIN; UPDATE library_task_locks SET mail_grant_id=gen_random_uuid();
                                     SELECT count(*) FROM library_locked; ROLLBACK;"""), "0")
        self.request(GROUP + "/sources/git-methods", method="DELETE", key="withdraw", owner=self.a)
        self.assertFalse(self.bootstrap())
        self.bind(item, status=404)
        self.request(packet(pending), "cache-b", owner=self.b, status=404)
        self.decide(pending, "approve", "cache-b", 404, review_digest=pending["review_digest"])
        self.request(asset(item) + "?source_id=library", "cache-b", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM readable_library"), "0")
