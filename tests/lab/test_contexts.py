"""D12/D16/E07: real proxy, task, import, mail and handoff authorization boundaries."""

from concurrent.futures import ThreadPoolExecutor
import json
import threading

from knowledge_fixture import REPORTS, Source
from test_service import GROUP, INBOX, SEND, LabCase, message
from tests.isolation.oracle import Run


CARDS = GROUP + "/contexts"
REQUESTS = GROUP + "/context-requests"
GRANTS = GROUP + "/grants"
TASK = "?task_id=t-42"
TO_B = {"kind": "agents", "ids": ["cache-b"]}
BASE = {"task_id": "t-42", "goal": "Align both measurement windows"}


def exact(card, version=1):
    return f"{CARDS}/{card}?version={version}"


def delta(card, after=0):
    return f"{CARDS}/{card}/changes?after={after}"


def mail(card, version, body="Compare denominators"):
    return {**message(body=body), "task_id": "t-42", "context_refs": [{"id": card, "version": version}]}


class Contexts(LabCase):
    def publish(self, key, actor="route-a", *, match=None, status=200, **fields):
        headers = {} if match is None else {"If-Match": str(match)}
        return self.request(CARDS, actor, {**BASE, **fields}, key, headers=headers, status=status)

    def bootstrap(self, actor):
        return self.request(GROUP + "/context/bootstrap", actor, {"task_id": "t-42"}, "resume")

    def ask(self, card, fields, key="ask"):
        data = {"context_id": card, "author_agent_id": "route-a", "task_id": "t-42",
                "mode": "follow", "fields": fields, "ttl_seconds": 600}
        request = self.request(REQUESTS, "cache-b", data, key)
        self.assertEqual(self.request(REQUESTS, "cache-b", data, key), request)
        return {"context_id": card, "reader_agent_id": "cache-b", "mode": "follow",
                "request_id": request["request_id"], "fields": fields, "version": 1}

    def test_targeted_version_does_not_float_and_revocation_removes_mail(self):
        run = Run()
        card = self.publish("one")["context_id"]
        self.publish("two", context_id=card, match=1, hypotheses=["May be a warm-up effect"])
        revision = {"context_id": card, "audience": TO_B, "plan_rev": "plan-4",
                    "next": run.sample("targeted_card"), "negative_results": ["No proof yet"]}
        target = self.publish("three", match='"2"', **revision)
        self.assertEqual((target["version"], len(target["grant_ids"])), (3, 1))
        run.check("route-a", "receipt", target)
        self.publish("four", context_id=card, match=3, next="Only the author gets this revision")
        self.assertEqual(self.publish("three", "second-device", match=2, **revision), target)
        for version in (1, 2, 4):
            self.request(exact(card, version), "cache-b", status=404)
        read = self.request(exact(card, 3), "cache-b")
        run.check("cache-b", "context", read, require="targeted_card")
        self.assertEqual((read["parent_version"], read["author_agent_id"]), (2, "route-a"))
        self.assertEqual(self.request(CARDS + TASK, "cache-b")["contexts"][0]["version"], 3)
        self.assertEqual(self.bootstrap("cache-b")["cards"][0]["version"], 3)
        self.assertEqual(self.bootstrap("review-c")["cards"], [])
        for outsider in ("review-c", "isolated", "other-workspace"):
            for path in (exact(card, 3), CARDS + TASK, GRANTS + TASK, REQUESTS + TASK, delta(card)):
                run.check(outsider, "context", self.request(path, outsider, status=404))
        self.request(delta(card), "cache-b", status=404)
        self.publish("edit", "cache-b", context_id=card, match=4, status=404)
        sent = mail(card, 3, run.sample("private_message"))
        self.request(SEND, data=sent, key="pinned", status=201)
        run.check("cache-b", "body", self.request(INBOX, "cache-b"), require="private_message")
        grant = GRANTS + "/" + target["grant_ids"][0]
        self.request(grant, "review-c", key="stop", method="DELETE", status=404)
        self.request(grant, key="stop", method="DELETE")
        self.request(grant, key="stop", method="DELETE")
        self.request(exact(card, 3), "cache-b", status=404)
        # A new grant to the same epoch must not resurrect pinned mail.
        self.request(GRANTS, data={"context_id": card, "reader_agent_id": "cache-b",
                                   "version": 3, "mode": "snapshot"}, key="restore", status=409)
        self.publish("three", match=2, status=404, **revision)
        self.request(SEND, data=sent, key="pinned", status=404)
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])
        self.assertFalse(self.request(CARDS + TASK, "cache-b")["contexts"])
        self.assertFalse(self.bootstrap("cache-b")["cards"])
        self.assertEqual(self.sql("SELECT count(*) FROM permitted_events WHERE agent_id='cache-b'"), "0")
        for table in ("action_receipts", "audit_events", "event_outbox"):
            run.check("route-a", "audit", self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        run.check("route-a", "log", (self.lab.root / "service.log").read_bytes())

    def test_two_sided_consent_coalesces_only_selected_fields(self):
        run = Run()
        card = self.publish("one", next="Private before approval")["context_id"]
        req = self.ask(card, ["progress", "next"])
        self.request(exact(card), "cache-b", status=404)
        self.assertEqual(self.request(REQUESTS + TASK)["requests"][0]["request_id"], req["request_id"])
        self.request(GRANTS, data={**req, "request_id": None}, key="unilateral", status=400)
        self.request(GRANTS, "cache-b", req, "forged", status=404)
        self.request(GRANTS, data={**req, "fields": ["goal", "progress", "next"]}, key="wide", status=404)
        self.request(GRANTS, data={**req, "fields": ["raw_session"]}, key="raw", status=400)
        self.publish("two", context_id=card, match=1, goal=run.sample("targeted_card"),
                     next="Check the denominator", progress="started")
        self.request(GRANTS, data=req, key="accept", status=412)
        req.update(version=2, fields=["next", "progress"])
        grant = self.request(GRANTS, data=req, key="accept")
        self.assertEqual(self.request(REQUESTS + TASK)["requests"], [])
        self.assertEqual(self.request(GRANTS + TASK, "cache-b")["grants"][0]["version"], 2)
        self.assertEqual(self.sql("""
            SELECT g.expires_at<=q.expires_at FROM context_grants g JOIN context_requests q USING (request_id)
        """), "t")
        self.request(GRANTS, data=req, key="reuse", status=409)
        self.request(exact(card, 1), "cache-b", status=404)
        for path in (exact(card, 2), CARDS + TASK, delta(card)):
            run.check("cache-b", "unselected", self.request(path, "cache-b"))
        self.assertFalse(self.bootstrap("cache-b")["cards"])
        self.request(SEND, data=mail(card, 2), key="no-full-read", status=404)
        self.assertEqual(self.sql("""
            SET ROLE ant_proxy;
            SELECT count(*) FROM readable_contexts WHERE agent_id='cache-b'
        """), "0")
        initial = self.request(delta(card, 1), "cache-b")
        self.assertTrue(initial["reset"])
        self.assertEqual(initial["changes"], {"progress": "started", "next": "Check the denominator"})
        reverse = self.publish("reverse", "cache-b", next="No reciprocal access")["context_id"]
        self.request(exact(reverse), status=404)
        self.publish("three", context_id=card, match=2, progress="intermediate", next="temporary")
        self.publish("four", context_id=card, match=3, progress="checked", hypotheses=[run.sample("targeted_card")])
        diff = self.request(delta(card, 2), "cache-b")
        run.check("cache-b", "unselected", diff)
        self.assertEqual((diff["version"], diff["parent_version"], diff["reset"]), (4, 3, False))
        self.assertEqual(diff["changes"], {"progress": "checked", "next": None})
        self.assertEqual(self.request(delta(card, 4), "cache-b")["changes"], {})
        self.request(delta(card, 5), "cache-b", status=410)
        self.assertEqual(self.request(GRANTS, data=req, key="accept"), grant)
        self.request(GRANTS + "/" + grant["grant_id"], "cache-b", key="leave", method="DELETE")
        self.request(GRANTS, data=req, key="accept", status=404)
        for path in (delta(card, 2), exact(card, 2), exact(card, 4)):
            self.request(path, "cache-b", status=404)
        self.assertEqual([c["context_id"] for c in self.request(CARDS + TASK, "cache-b")["contexts"]], [reverse])
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "0")

    def test_version_race_replay_and_transaction_failure(self):
        for invalid in ({"author_agent_id": "cache-b"}, {"group_id": "pd-routing"}, {"ttl_seconds": 0},
                        {"goal": "é" * 2049}, {"facts": [{"text": "Unpinned", "ref": "unlisted"}]},
                        {"audience": {"kind": "agents", "ids": ["cache-b", "cache-b"]}}):
            self.publish("invalid", status=400, **invalid)
        self.publish("bad-reader", audience={"kind": "agents", "ids": ["cache-b", "review-c"]}, status=404)
        self.sql("""
            CREATE FUNCTION stop_card() RETURNS trigger LANGUAGE plpgsql AS
                $$ BEGIN RAISE EXCEPTION 'synthetic interruption'; END; $$;
            CREATE TRIGGER interrupt BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION stop_card();
        """)
        self.publish("first", audience=TO_B, status=503)
        self.sql("DROP TRIGGER interrupt ON audit_events")
        self.assertEqual(self.sql("""
            SELECT (SELECT count(*) FROM contexts), (SELECT count(*) FROM context_versions),
                   (SELECT count(*) FROM context_grants), (SELECT count(*) FROM action_receipts)
        """), "0|0|0|0")
        first = self.publish("first", audience=TO_B)
        card = first["context_id"]
        _, other = self.lab.proxy()
        self.assertEqual(self.request(CARDS, "second-device", {**BASE, "audience": TO_B},
                                      "first", port=other), first)
        self.publish("first", goal="different", status=409)
        self.publish("revise", context_id=card, status=412)
        self.publish("revise", context_id=card, match='W/"1"', status=400)
        gate = threading.Barrier(2)

        def update(actor, port):
            gate.wait(timeout=5)
            body = {**BASE, "context_id": card, "progress": actor}
            conn = self.open_request(CARDS, actor, body, actor, headers={"If-Match": '"1"'}, port=port)
            try:
                with conn.getresponse() as res:
                    return res.status, actor, json.loads(res.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            a = pool.submit(update, "route-a", self.port)
            b = pool.submit(update, "second-device", other)
            won, lost = sorted((a.result(), b.result()))
        self.assertEqual((won[0], lost[0]), (200, 412))
        self.assertEqual(won[2], self.publish(won[1], match=1, progress=won[1], context_id=card))
        self.publish(won[1], match=2, progress=won[1], context_id=card, status=409)
        self.assertEqual(self.request(exact(card, 2))["changed_fields"], ["progress"])
        self.assertEqual(self.sql("""
            SELECT count(*),has_table_privilege('ant_proxy','context_versions','UPDATE'),
                   has_table_privilege('ant_worker','context_versions','SELECT') FROM context_versions
        """), "2|f|f")
        self.request(CARDS + "/" + card, key="withdraw", method="DELETE", headers={"If-Match": "1"}, status=412)
        self.request(CARDS + "/" + card, key="withdraw", method="DELETE", headers={"If-Match": '"2"'})
        self.request(exact(card, 2), status=404)
        self.request(exact(card, 1), "cache-b", status=404)
        self.publish("first", audience=TO_B, status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM readable_contexts"), "0")

    def test_new_task_snapshot_request_and_expiry(self):
        task = {"task_id": "t-new", "participants": ["route-a", "cache-b"], "observers": ["review-c"]}
        self.request(GROUP + "/tasks", data=task, key="create-task")
        card = self.publish("public", task_id="t-new", audience={"kind": "task"})["context_id"]
        self.request(exact(card), "review-c", status=404)
        self.request(exact(card), "cache-b")
        self.assertFalse(self.request(CARDS + TASK, "cache-b")["contexts"])
        self.publish("move", context_id=card, match=1, status=404)
        self.publish("private", task_id="t-new", context_id=card, match=1, next="Approved field")
        req = {"task_id": "t-new", "author_agent_id": "route-a", "mode": "snapshot", "fields": ["next"]}
        self.request(REQUESTS, "review-c", req, "observer", status=404)
        first = self.request(REQUESTS, "cache-b", req, "first")["request_id"]
        self.request(REQUESTS + "/" + first, key="decline", method="DELETE")
        grant = {"context_id": card, "reader_agent_id": "cache-b", "version": 2,
                 "mode": "snapshot", "fields": ["next"], "request_id": first}
        self.request(GRANTS, data=grant, key="late", status=409)
        grant["request_id"] = self.request(REQUESTS, "cache-b", req, "again")["request_id"]
        self.request(GRANTS, data=grant, key="approve")
        limited = self.request(exact(card, 2), "cache-b")
        self.assertTrue(limited["partial"] and "goal" not in limited)
        self.assertEqual(limited["next"], "Approved field")
        # Only v1 is a complete snapshot; v2 must not displace it in handoff.
        handoff = self.request(GROUP + "/context/bootstrap", "cache-b", {"task_id": "t-new"}, "resume")
        self.assertEqual([c["version"] for c in handoff["cards"]], [1])
        self.request(delta(card), "cache-b", status=404)
        self.sql("UPDATE context_grants SET expires_at=now()-interval '1 second' WHERE version=2")
        self.request(exact(card, 2), "cache-b", status=404)
        self.request(GRANTS, data=grant, key="approve", status=404)
        self.request(exact(card), "cache-b")
        self.sql("UPDATE contexts SET expires_at=now()-interval '1 second'")
        self.request(exact(card), "cache-b", status=404)
        self.request(exact(card, 2), status=404)

    def test_original_discussion_and_binding_are_independent_fences(self):
        card = self.publish("one", audience=TO_B)["context_id"]
        pending = self.ask(card, ["next"])
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE agent_id='cache-b'")
        self.request(exact(card), "cache-b", status=404)
        self.assertFalse(self.request(REQUESTS + TASK)["requests"])
        self.request(GRANTS, data=pending, key="accept", status=404)
        self.publish("one", audience=TO_B, status=404)
        self.publish("two", match=1, context_id=card, audience=TO_B)
        self.request(exact(card, 2), "cache-b")
        # Even reusing the same discussion UUID cannot cross an epoch.
        self.sql("""
            UPDATE group_agents SET active=false WHERE workspace_id='lab' AND agent_id='cache-b';
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
                VALUES ('lab','pd-routing','cache-b',2,'user-b');
            INSERT INTO task_agents (workspace_id,group_id,task_id,agent_id,membership_epoch,mail_grant_id)
                SELECT workspace_id,group_id,task_id,agent_id,2,mail_grant_id FROM task_agents
                WHERE agent_id='cache-b' AND membership_epoch=1;
        """)
        self.lab.session("rejoined", "cache-b", epoch=2)
        self.request(exact(card, 2), "cache-b", status=401)
        self.request(exact(card, 2), "rejoined", status=404)
        self.assertEqual(self.request(CARDS + TASK, "rejoined")["contexts"], [])
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE agent_id='route-a'")
        self.request(exact(card), status=404)
        self.publish("three", match=2, context_id=card, status=404)

    def test_lost_evidence_hides_whole_card_even_without_refs_in_projection(self):
        _, port = self.lab.ingest()
        source = Source(self, REPORTS, port)
        manifest = source.preview()
        source.approve()
        pin = {"source_id": REPORTS, "asset_id": "full", "version": manifest["source_revision"]}
        self.publish("early", refs=[pin], status=404)
        source.collect("upload")
        source.wait()
        run = Run()
        info = {"refs": [pin], "facts": [{"text": "Includes warm-up", "ref": "full"}],
                "goal": run.sample("targeted_card")}
        self.request(GROUP + "/tasks", data={"task_id": "other-task", "participants": ["route-a", "cache-b"]},
                     key="other-task")
        self.publish("wrong-task", task_id="other-task", audience=TO_B, status=404, **info)
        card = self.publish("pinned", audience=TO_B, **info)["context_id"]
        private = self.publish("followed", **info)["context_id"]
        follow = self.ask(private, ["facts", "goal"])
        self.request(GRANTS, data=follow, key="consent")
        self.request(SEND, data=mail(card, 1), key="mail", status=201)
        projected = self.request(delta(private), "cache-b")["changes"]
        self.assertEqual(projected["facts"], [{"text": "Includes warm-up"}])
        run.check("cache-b", "context", projected, require="targeted_card")
        self.publish("drop-dependency", context_id=card, match=1, status=400)
        self.assertEqual(self.sql("""
            BEGIN;
            UPDATE context_versions SET pins=jsonb_set(pins,'{0,run_id}',to_jsonb(gen_random_uuid()));
            SELECT count(*) FROM readable_contexts;
            ROLLBACK;
        """), "0")
        self.sql("DELETE FROM source_readers WHERE agent_id='cache-b'")
        self.request(exact(card), "cache-b", status=404)
        self.request(exact(card))
        self.request(delta(private), "cache-b", status=404)
        self.publish("denied", audience=TO_B, status=404, **info)
        self.publish("blocked-follow", context_id=private, match=1, status=404, **info)
        restore_fixture = """
            INSERT INTO source_readers (binding_id,agent_id,membership_epoch,mail_grant_id)
              SELECT b.binding_id,t.agent_id,t.membership_epoch,t.mail_grant_id FROM source_bindings b
                JOIN task_agents t USING (workspace_id,group_id,task_id)
               WHERE b.source_id='svc-results' AND t.agent_id IN ('route-a','cache-b')
               ON CONFLICT DO NOTHING;
        """
        self.sql(restore_fixture)
        self.request(exact(card), "cache-b")
        # The reader still has the evidence but the original author no longer does.
        self.sql("DELETE FROM source_readers WHERE agent_id='route-a'")
        self.assertEqual(self.sql("""
            SELECT count(*) FROM readable_assets WHERE agent_id='cache-b' AND asset_id='full'
        """), "1")
        self.request(exact(card), "cache-b", status=404)
        self.request(delta(private), "cache-b", status=404)
        self.sql(restore_fixture)
        self.request(delta(private), "cache-b")
        self.assertEqual(len(self.request(INBOX, "cache-b")["deliveries"]), 1)
        source.write(source.url, None, method="DELETE")
        for actor in ("route-a", "cache-b"):
            self.assertFalse(self.request(CARDS + TASK, actor)["contexts"])
            self.assertFalse(self.request(GRANTS + TASK, actor)["grants"])
            self.assertFalse(self.bootstrap(actor)["cards"])
            self.request(exact(card), actor, status=404)
            self.request(exact(private), actor, status=404)
        self.assertFalse(self.request(INBOX, "cache-b")["deliveries"])
        self.request(delta(private), "cache-b", status=404)
        self.request(GRANTS, data=follow, key="consent", status=404)
        self.publish("pinned", audience=TO_B, status=404, **info)
        self.publish("new", context_id=card, match=1, status=404)
