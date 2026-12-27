"""D03: transaction boundaries, frozen audiences and live access on private PG16."""

from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
import threading
import uuid

from sandbox import DB, ROOT
from test_identity import AGENTS, LOGINS
from test_service import CLAIM, EVENTS, GROUP, INBOX, RESOLVE, SEND, SEND_TARGET, VERSION, LabCase, message
from tests.isolation.oracle import Run, assert_deliveries


def group(**fields):
    return {**message(), "target": {"kind": "group", "id": "pd-routing"}, **fields}


def task(**fields):
    return {**message(), "target": {"kind": "task", "id": "t-42"}, **fields}


class Mail(LabCase):
    def send(self, key, data, actor="route-a", **kwargs):
        return self.request(SEND, actor, data, key, status=201, **kwargs)

    def inbox(self, actor):
        return self.request(INBOX, actor)["deliveries"]

    def deliveries(self, expected):
        actual = self.sql("SELECT json_build_array(message_id,agent_id,membership_epoch) FROM deliveries")
        assert_deliveries(expected, map(json.loads, actual.splitlines()))

    def login(self, alias):
        result = self.request(LOGINS, "user-" + alias, {"device_id": "desk"}, "login", status=201)
        self.lab.tokens[alias] = result.pop("token")

    def add_agent(self):
        self.login("b")
        body = {"agent_id": "extra-b"}
        self.request(AGENTS, "b", body, "register", status=201)
        self.request(GROUP + "/join", "b", body, "join", status=201)
        self.lab.session("extra-b", "extra-b")

    def test_group_thread_has_one_body_and_separate_delivery_and_event_positions(self):
        self.request(CLAIM, "cache-b", VERSION, "work")
        first = self.send("first", group(body="first group message"))
        second = self.send("second", group(body="follow-up", thread_id=first["thread_id"]))
        self.assertEqual(first["thread_id"], second["thread_id"])
        self.assertNotEqual(first["message_id"], second["message_id"])
        self.assertEqual(self.send_counts(), {
            "messages": 2, "deliveries": 4, "command_receipts": 3, "audit_events": 3, "event_outbox": 5,
        })
        self.assertEqual(self.sql("""
            SELECT (SELECT count(*) FROM threads), (SELECT count(*) FROM thread_members),
                   (SELECT count(*) FROM messages WHERE body='first group message'),
                   (SELECT count(DISTINCT delivery_id) FROM deliveries);
            SELECT agent_id,last_seq,last_position FROM inbox_heads ORDER BY agent_id;
        """), "1|3|1|4\ncache-b|2|3\nreview-c|2|2")
        for actor in ("cache-b", "review-c"):
            rows = self.inbox(actor)
            self.assertEqual([r["seq"] for r in rows], [1, 2])
            self.assertEqual([r["message_id"] for r in rows], [first["message_id"], second["message_id"]])
            self.assertTrue(all(r["target"] == group()["target"] for r in rows))
        for actor in ("route-a", "second-device", "other-workspace"):
            self.assertFalse(self.inbox(actor))
        self.assertEqual(self.sql("""
            SELECT count(*) FROM event_outbox e
              JOIN deliveries d USING (workspace_id,group_id,thread_id,agent_id,membership_epoch)
              JOIN audit_events a ON e.request_id=a.request_id
              JOIN command_receipts c ON c.receipt_id=a.request_id
             WHERE e.kind='inbox.updated' AND d.message_id::text=a.object_id
               AND c.result->>'message_id'=a.object_id
        """), "4")

    def test_reply_cannot_quote_a_private_branch_or_change_threads(self):
        root = self.send("root", group())
        run = Run()
        private = self.send("private", {**message("route-a", run.sample("private_message")),
                                        "reply_to": root["message_id"]}, "cache-b")
        self.assertEqual(private["thread_id"], root["thread_id"])
        run.check("route-a", "body", self.inbox("route-a"), require="private_message")
        self.assertEqual(self.inbox("route-a")[0]["target"], {"kind": "agent", "id": "route-a"})
        for actor, data in (
            ("route-a", group(reply_to=private["message_id"])),
            ("review-c", {**message(), "reply_to": private["message_id"]}),
            ("review-c", {**message(), "reply_to": root["message_id"]}),
            ("cache-b", task(thread_id=root["thread_id"])),
            ("cache-b", {**message("route-a"), "thread_id": str(uuid.uuid4()), "reply_to": root["message_id"]}),
            ("route-a", {**message(), "thread_id": root["thread_id"]}),
        ):
            self.request(SEND, actor, data, "denied", status=404)
        nested = self.send("nested", {**message(), "reply_to": private["message_id"]})
        public = self.send("public", group(reply_to=root["message_id"]), "cache-b")
        self.assertEqual(nested["thread_id"], public["thread_id"])
        third = self.inbox("review-c")
        self.assertEqual([r["message_id"] for r in third], [root["message_id"], public["message_id"]])
        run.check("review-c", "body", third)
        for table in ("threads", "thread_members", "deliveries", "command_receipts", "audit_events", "event_outbox"):
            run.check("cache-b", table, self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        run.check("cache-b", "log", (self.lab.root / "service.log").read_bytes())

    def test_late_join_and_new_epoch_do_not_retarget_or_restore_old_mail(self):
        self.login("a")
        self.login("c")
        root = self.send("root", group())
        self.add_agent()
        self.assertEqual(root, self.send("root", group(), "second-device"))
        followup = group(thread_id=root["thread_id"])
        self.send("same-thread", followup)
        self.assertFalse(self.inbox("extra-b"))
        self.request(SEND, "extra-b", followup, "not-mine", status=404)

        self.request(GROUP + "/members/user-c", "a", key="remove", method="DELETE")
        invite = self.request(GROUP + "/invitations", "a", {"user_id": "user-c"}, "invite", status=201)
        self.request(GROUP + "/join", "c", {"agent_id": "review-c", "invitation_id": invite["invitation_id"]},
                     "rejoin", status=201)
        self.lab.session("new-c", "review-c", epoch=2)
        self.assertFalse(self.inbox("new-c"))
        self.request(SEND, "new-c", followup, "not-mine", status=404)
        self.request(RESOLVE, data=SEND_TARGET, key="root", status=404)
        self.request(SEND, data=group(), key="root", status=404)
        self.request(SEND, data=group(body="changed"), key="root", status=404)
        self.request(SEND, data=followup, key="missing-one", status=404)
        self.assertEqual(len(self.inbox("cache-b")), 2)
        # The unrelated removal cannot prohibit a narrow answer from B to A.
        self.send("private", {**message("route-a"), "reply_to": root["message_id"]}, "cache-b")
        new = self.send("new", group())
        for actor in ("extra-b", "new-c"):
            self.assertEqual([r["message_id"] for r in self.inbox(actor)], [new["message_id"]])

    def test_task_grant_is_separate_from_claim_and_rechecked_on_read_reply_and_replay(self):
        self.sql("UPDATE task_agents SET can_claim=false WHERE agent_id='cache-b'")
        first = self.send("task", task())
        self.assertEqual(self.send("task", task(task_id="t-42")), first)
        self.request(SEND, "review-c", task(), "status-only", status=404)
        self.request(SEND, data={**message("review-c"), "task_id": "t-42"}, key="private", status=404)
        self.assertFalse(self.inbox("review-c"))
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE agent_id='review-c'")
        self.send("continue", task(thread_id=first["thread_id"]))
        self.send("private", {**message(), "task_id": "t-42"})
        self.assertFalse(self.inbox("review-c"))
        private = self.send("reply", {**message("route-a"), "reply_to": first["message_id"]}, "cache-b")
        answer = self.inbox("route-a")[0]
        self.assertEqual((answer["target"]["kind"], answer["task_id"]), ("agent", "t-42"))
        self.request(SEND, data=task(reply_to=private["message_id"]), key="expand", status=404)
        rows = self.inbox("cache-b")
        self.assertEqual([r["target"]["kind"] for r in rows], ["task", "task", "agent"])
        self.assertTrue(all(r["task_id"] == "t-42" for r in rows))
        old_event = self.sql("SELECT event_id FROM event_outbox WHERE agent_id='cache-b' AND position=1")
        self.sql("UPDATE task_agents SET mail_grant_id=NULL WHERE agent_id='cache-b'")
        self.request(RESOLVE, data=SEND_TARGET, key="task", status=404)
        self.request(SEND, data=task(), key="task", status=404)
        self.request(SEND, data=task(thread_id=first["thread_id"]), key="after", status=404)
        self.request(INBOX + "?after=" + rows[0]["delivery_id"], "cache-b", status=410)
        self.request(EVENTS, "cache-b", last=old_event, status=410)
        self.assertFalse(self.inbox("cache-b"))
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE agent_id='cache-b'")
        self.request(SEND, "cache-b", {**message("route-a"), "reply_to": first["message_id"]}, "old", status=404)
        fresh = self.send("new", task())
        self.assertEqual([r["message_id"] for r in self.inbox("cache-b")], [fresh["message_id"]])
        self.assertEqual(self.inbox("review-c")[0]["message_id"], fresh["message_id"])
        conn = self.open_request(EVENTS, "cache-b")
        try:
            with conn.getresponse() as stream:
                self.assertTrue(stream.readline().startswith(b"id: "))
                hint = json.loads(stream.readline().removeprefix(b"data: "))
                self.assertEqual(set(hint), {"position", "type", "event_id", "schema_version"})
                self.assertEqual(hint["position"], 4)
        finally:
            conn.close()

    def test_invalid_or_empty_audience_cannot_reserve_a_key(self):
        for data in (group(task_id="t-42"), task(task_id="other"), group(thread_id="x"),
                     group(recipients=["cache-b"]), task(target={"kind": "task", "id": ".."}),
                     group(target={**group()["target"], "agent_id": "cache-b"}), message("route-a")):
            self.request(SEND, data=data, key="retry", status=400)
        self.request(SEND, data=group(target={"kind": "group", "id": "isolated-lab"}), key="retry", status=404)
        self.request(SEND, data=task(target={"kind": "task", "id": "unknown"}), key="retry", status=404)
        self.request(SEND, "other-workspace", group(), "retry", status=404)
        self.request(SEND, "isolated", group(), "retry", status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM threads"), "0")
        self.assertFalse(any(self.send_counts().values()))
        self.send("retry", group())

    def test_recipient_limit_rejects_whole_batch_without_revealing_a_task(self):
        # Put the sender after the cutoff in ID order. Status-only review-c
        # must see a hidden task, not even an indication that it is large.
        self.sql("""
            INSERT INTO agents SELECT 'lab','extra-'||n,'user-b' FROM generate_series(1,100) n;
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
                SELECT workspace_id,'pd-routing',agent_id,1,owner_id FROM agents WHERE agent_id LIKE 'extra-%';
            INSERT INTO task_agents (workspace_id,group_id,task_id,agent_id,membership_epoch,mail_grant_id)
                SELECT workspace_id,'pd-routing','t-42',agent_id,1,gen_random_uuid()
                  FROM agents WHERE agent_id LIKE 'extra-%';
        """)
        self.request(SEND, "review-c", task(), "invisible", status=404)
        self.request(SEND, data=group(), key="retry", status=400)
        self.request(SEND, data=task(), key="retry", status=400)
        self.assertFalse(any(self.send_counts().values()))
        self.assertEqual(self.sql("SELECT count(*) FROM threads"), "0")
        self.sql("UPDATE group_agents SET active=false WHERE agent_id IN ('extra-1','extra-2')")
        accepted = self.send("retry", group())
        self.assertEqual(self.send("retry", group(), "second-device"), accepted)
        self.assertEqual(self.send_counts(), {
            "messages": 1, "deliveries": 100, "command_receipts": 1, "audit_events": 1, "event_outbox": 100,
        })

    def test_larger_atomic_send_stays_frozen_and_replayable_on_a_default_proxy(self):
        _, large = self.lab.proxy(AGENTANT_MAIL_MAX_RECIPIENTS="256")
        self.sql("""
            INSERT INTO agents SELECT 'lab','extra-'||n,'user-b' FROM generate_series(1,255) n;
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
                SELECT workspace_id,'pd-routing',agent_id,1,owner_id FROM agents WHERE agent_id LIKE 'extra-%';
        """)
        self.request(SEND, data=group(), key="large", port=large, status=400)  # 257 recipients
        self.sql("UPDATE group_agents SET active=false WHERE agent_id='extra-255'")
        self.request(SEND, data=group(), key="large", status=400)
        self.assertFalse(any(self.send_counts().values()))

        # Even across two worker batches, losing a single outbox row rolls
        # back the *one* command, audience, message, counters and deliveries.
        self.sql("""
            CREATE FUNCTION omit_large() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;
            CREATE TRIGGER omit_large BEFORE INSERT ON event_outbox FOR EACH ROW
              WHEN (NEW.agent_id='extra-254') EXECUTE FUNCTION omit_large();
        """)
        self.request(SEND, data=group(), key="large", port=large, status=503)
        self.sql("DROP TRIGGER omit_large ON event_outbox")
        self.assertFalse(any(self.send_counts().values()))
        self.assertEqual(self.sql("SELECT (SELECT count(*) FROM threads),(SELECT count(*) FROM inbox_heads)"), "0|0")

        accepted = self.send("large", group(), port=large)
        self.assertEqual(self.send("large", group(), "second-device"), accepted)
        self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="large")["result"], accepted)
        self.assertEqual(self.send_counts(), {
            "messages": 1, "deliveries": 256, "command_receipts": 1, "audit_events": 1, "event_outbox": 256,
        })
        path = SEND + "/" + accepted["message_id"] + "/receipts"
        self.assertEqual(len(self.request(path)["receipts"]), 256)
        self.assertEqual(len(self.request(path, "cache-b")["receipts"]), 1)
        self.lab.worker()
        self.wait_sql("SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL", "0")
        self.assertEqual(self.sql("SELECT count(DISTINCT xmin::text) FROM event_outbox"), "2")

        self.add_agent()
        follow = group(thread_id=accepted["thread_id"])
        self.request(SEND, "extra-b", follow, "not-mine", status=404)
        self.request(SEND, data=follow, key="follow", status=400)
        self.send("follow", follow, port=large)
        self.assertEqual(self.sql("SELECT count(*),count(DISTINCT agent_id) FROM deliveries"), "512|256")
        self.assertFalse(self.inbox("extra-b"))
        self.sql("UPDATE group_agents SET active=false WHERE agent_id='extra-1'")
        self.request(RESOLVE, data=SEND_TARGET, key="large", status=404)
        self.request(SEND, data=follow, key="lost-one", port=large, status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries"), "512")

    def test_downgrade_refuses_even_a_private_task_thread(self):
        sent = self.send("private", {**message(), "task_id": "t-42"})
        result = subprocess.run(
            ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-h", str(self.lab.root),
             "-p", "5432", "-U", "lab_admin", "-d", DB, "--single-transaction",
             "-f", ROOT / "db/migrations/0004_mail.down.sql"],
            env=self.lab.env, text=True, capture_output=True, timeout=15,
        )
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("Cannot downgrade a mailbox", result.stderr)
        self.assertEqual(self.inbox("cache-b")[0]["message_id"], sent["message_id"])
        self.sql("UPDATE task_agents SET mail_grant_id=NULL WHERE agent_id='cache-b'")
        self.assertFalse(self.inbox("cache-b"))

    def test_partial_writes_roll_back_the_entire_group_and_allow_a_clean_retry(self):
        # Suppress just one row, without raising a SQL error. A successful
        # transaction must still account for every intended side effect.
        self.sql("CREATE FUNCTION omit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$")
        for table in ("thread_members", "inbox_heads", "deliveries", "command_receipts", "audit_events", "event_outbox"):
            with self.subTest(table=table):
                verb = "UPDATE" if table == "command_receipts" else "INSERT"
                skipped = "route-a" if table in ("command_receipts", "audit_events") else "review-c"
                self.sql(f"""CREATE TRIGGER omit BEFORE {verb} ON {table} FOR EACH ROW
                             WHEN (NEW.agent_id='{skipped}') EXECUTE FUNCTION omit()""")
                self.request(SEND, data=group(), key="retry", status=503)
                self.sql(f"DROP TRIGGER omit ON {table}")
                self.assertFalse(any(self.send_counts().values()))
                self.assertEqual(self.sql("""
                    SELECT (SELECT count(*) FROM threads), (SELECT count(*) FROM thread_members),
                           (SELECT count(*) FROM inbox_heads)
                """), "0|0|0")
                self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="retry"), {"status": "unknown"})
        sent = self.send("retry", group())
        self.deliveries([(sent["message_id"], agent, 1) for agent in ("cache-b", "review-c")])
        self.assertEqual(self.sql("SELECT min(last_seq),max(last_position) FROM inbox_heads"), "1|1")
        self.sql("DELETE FROM command_receipts")
        self.request(SEND, data=group(), key="retry", status=410)
        self.assertEqual(self.sql("SELECT count(*) FROM threads"), "1")

    def test_overlapping_sends_and_unobserved_commit_across_two_proxies(self):
        _, other = self.lab.proxy()
        conn = self.open_request(SEND, data=group(), key="lost")
        try:
            self.wait_sql("SELECT count(*) FROM event_outbox", "2")
        finally:
            conn.close()
        original = self.request(RESOLVE, "second-device", SEND_TARGET, "lost", port=other)["result"]
        self.assertEqual(original, self.send("lost", group(), "second-device", port=other))
        for change in (group(body="other"), task(), group(thread_id=original["thread_id"]), message()):
            error = self.request(SEND, data=change, key="lost", status=409)
            self.assertEqual(error["code"], "idempotency_conflict")
        actors = ("route-a", "cache-b", "review-c")
        gate = threading.Barrier(6)

        def submit(i):
            actor = actors[i % 3]
            gate.wait(timeout=10)
            return self.send(f"batch-{i // 6}", group(), actor, port=other if i % 2 else self.port)

        with ThreadPoolExecutor(max_workers=6) as pool:
            results = list(pool.map(submit, range(18)))
        expected = [(original["message_id"], actor, 1) for actor in actors[1:]]
        for i, result in enumerate(results):
            if i % 6 < 3:
                self.assertEqual(result, results[i + 3])
                expected.extend((result["message_id"], a, 1) for a in actors if a != actors[i % 3])
        self.deliveries(expected)
        self.assertEqual(self.send_counts(), {
            "messages": 10, "deliveries": 20, "command_receipts": 10, "audit_events": 10, "event_outbox": 20,
        })
        for actor in actors:
            rows = self.inbox(actor)
            self.assertEqual([r["seq"] for r in rows], list(range(1, len(rows) + 1)))
        self.assertEqual(self.sql("""
            SELECT count(*) FROM event_outbox e JOIN deliveries d
              USING (workspace_id,group_id,thread_id,agent_id,membership_epoch)
             WHERE e.position=d.seq
        """), "20")

    def test_removal_is_ordered_against_all_of_one_owners_agents(self):
        self.login("a")
        self.add_agent()
        _, other = self.lab.proxy()
        gate = threading.Barrier(2)

        def withdraw():
            gate.wait(timeout=5)
            self.request(GROUP + "/members/user-b", "a", key="remove", method="DELETE", port=other)

        with ThreadPoolExecutor(max_workers=1) as pool:
            removed = pool.submit(withdraw)
            gate.wait(timeout=5)
            self.send("racing", group())
            removed.result()
        recipients = self.sql("SELECT agent_id FROM deliveries ORDER BY agent_id").splitlines()
        self.assertIn(recipients, [["review-c"], ["cache-b", "extra-b", "review-c"]])
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), str(len(recipients)))
        self.assertEqual(self.sql("SELECT member_count FROM threads"), str(len(recipients) + 1))
        self.request(RESOLVE, data=SEND_TARGET, key="racing", status=404 if len(recipients) > 1 else 200)

    def test_snapshot_is_immutable_and_required_for_readiness(self):
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_proxy','thread_members','UPDATE'),
                   has_table_privilege('ant_proxy','threads','DELETE'),
                   has_column_privilege('ant_proxy','task_agents','mail_grant_id','UPDATE'),
                   has_table_privilege('ant_worker','thread_members','SELECT'),
                   has_column_privilege('ant_worker','event_outbox','thread_id','SELECT'),
                   has_table_privilege('ant_worker','readable_deliveries','SELECT')
        """), "f|f|f|f|f|f")
        self.sql("ALTER VIEW readable_events RENAME TO unavailable")
        self.request("/readyz", None, status=503)
        self.sql("ALTER VIEW unavailable RENAME TO readable_events")
        self.request("/readyz", None)
