"""Black-box G0 and shared service checks. Never accept an external database or URL."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from functools import cache
from http.client import HTTPConnection
import json
import re
import secrets
import subprocess
import threading
import time
import unittest
import uuid

from sandbox import DB, disposable, stop_process
from tests.contracts.check import component, json_wire, sample, spec
from tests.isolation.oracle import Run, assert_deliveries, assert_transaction

GROUP = "/ant/v1/groups/pd-routing"
SEND = GROUP + "/messages"
INBOX = GROUP + "/inbox"
CLAIM = GROUP + "/tasks/t-42/items/item-1/claim"
RESOLVE = "/ant/v1/operations/resolve"
EVENTS = "/ant/v1/events"
SEND_TARGET = {"operation": "send_message", "group_id": "pd-routing"}
CLAIM_TARGET = {
    "operation": "claim_item", "group_id": "pd-routing", "task_id": "t-42", "item_id": "item-1",
}
VERSION = {"plan_rev": "plan-4", "item_version": 1}


def message(recipient="cache-b", body="Please check the windows"):
    return {"target": {"kind": "agent", "id": recipient}, "type": "question", "body": body}


@cache
def response_contracts():
    doc = spec("ant")
    success = []
    for template, verbs in doc["paths"].items():
        path = re.compile(re.sub(r"\{\w+\}", "[^/]+", template))
        for verb, operation in verbs.items():
            for code, reply in operation["responses"].items():
                if code.startswith("2") and "application/json" in reply.get("content", {}):
                    success.append((verb.upper(), path, int(code), json_wire(doc, reply)))
    return success, component(doc, "Error")


class LabCase(unittest.TestCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        _, self.port = self.lab.proxy()
        self.sql = self.lab.sql

    def open_request(self, path, actor="route-a", data=None, key=None, port=None, last=None,
                     method=None, owner=None, headers=None):
        headers = {"Content-Type": "application/json", **(headers or {})}
        if actor:
            headers["Authorization"] = "Bearer " + self.lab.tokens[actor]
        if owner:
            headers["X-Owner-Authorization"] = "Bearer " + self.lab.tokens[owner]
        if key is not None:
            headers["Idempotency-Key"] = key
        if last is not None:
            headers["Last-Event-ID"] = last
        conn = HTTPConnection("127.0.0.1", port or self.port, timeout=10)
        conn.request(method or ("GET" if data is None else "POST"), path,
                     None if data is None else json.dumps(data), headers)
        return conn

    def request(self, path, actor="route-a", data=None, key=None, *, method=None, status=200, **kwargs):
        method = method or ("GET" if data is None else "POST")
        conn = self.open_request(path, actor, data, key, method=method, **kwargs)
        try:
            with conn.getresponse() as res:
                body = json.loads(res.read())
                if res.status == 503 and status != 503:
                    # The server only logs SQLSTATE and fixed admission labels.
                    # Never dump raw query text, request bodies or credentials.
                    log = (self.lab.root / "service.log").read_text()
                    reasons = re.findall(r"SQLSTATE [A-Z0-9]{5}|reason=[a-z_]+", log)
                    self.fail(f"{path}: unexpected 503, last service codes: {reasons[-4:]}")
                self.assertEqual(res.status, status, (path, body.get("code")))
                success, error = response_contracts()
                resource = path.partition("?")[0]
                schema = error if status >= 400 else next((
                    schema for verb, route, code, schema in success
                    if verb == method and code == status and route.fullmatch(resource)
                ), None)
                # Never print the raw response on a validation failure: the
                # first successful credential exchange includes a secret.
                self.assertIsNotNone(schema, f"No JSON contract for {method} {resource} {status}")
                self.assertTrue(schema.is_valid(body), f"Invalid reply for {method} {resource} {status}")
                request_id = res.getheader("X-Request-Id")
                self.assertIsNotNone(request_id)
                uuid.UUID(request_id)
                if status >= 400:
                    self.assertEqual(set(body), {"code", "request_id", "retryable", "safe_message"})
                    self.assertEqual(body["request_id"], request_id)
                    if status == 503:
                        self.assertTrue(body["retryable"])
                        self.assertIsNotNone(res.getheader("Retry-After"))
                return body
        finally:
            conn.close()

    def wait_sql(self, query, expected):
        deadline = time.monotonic() + 8
        while time.monotonic() < deadline:
            if self.sql(query) == expected:
                return
            time.sleep(0.1)
        self.fail("Database condition not reached: " + query)

    def assert_inflight_revoked(self, change, lock_query, path, actor, data, key):
        # Commit only once the request is waiting on this transaction's row
        # lock, so the statement snapshot still contains the previous grant.
        barrier = subprocess.Popen(
            ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-h", self.lab.root,
             "-p", "5432", "-U", "lab_admin", "-d", DB, "-c", "BEGIN; " + change, "-f", "-"],
            stdin=subprocess.PIPE, stdout=self.lab.log, stderr=self.lab.log,
            env={**self.lab.env, "PGAPPNAME": "lab-revocation"}, text=True,
        )
        self.addCleanup(stop_process, barrier)
        self.addCleanup(barrier.stdin.close)
        self.wait_sql("""SELECT count(*) FROM pg_stat_activity WHERE application_name='lab-revocation'
                      AND state='idle in transaction'""", "1")
        with closing(self.open_request(path, actor, data, key)) as conn:
            self.wait_sql(f"""SELECT count(*) FROM pg_stat_activity w JOIN pg_stat_activity b
                          ON b.pid=ANY(pg_blocking_pids(w.pid)) WHERE w.usename='ant_proxy'
                          AND b.application_name='lab-revocation' AND strpos(w.query,'{lock_query}')>0""", "1")
            barrier.communicate("COMMIT;\n", timeout=5)
            self.assertEqual(barrier.returncode, 0)
            with conn.getresponse() as res:
                self.assertEqual(res.status, 404)
                self.assertEqual(json.loads(res.read())["code"], "not_found")

    def send_counts(self):
        tables = ("messages", "deliveries", "command_receipts", "audit_events", "event_outbox")
        counts = self.sql("SELECT " + ", ".join(f"(SELECT count(*) FROM {t})" for t in tables))
        return dict(zip(tables, map(int, counts.split("|")), strict=True))


class Service(LabCase):
    def test_model_off_and_ingest_separation(self):
        self.assertEqual(self.request("/healthz", None), {"status": "ok"})
        self.assertEqual(self.request("/readyz", None), {"status": "ready"})
        caps = self.request("/ant/v1/capabilities", None)
        self.assertCountEqual(caps["features"], sample("capabilities")["features"])
        run = Run()
        for actor in (None, "route-a"):
            response = self.request("/model/v1/chat/completions", actor,
                                    {"input": run.sample("model_fragment")}, status=404)
            run.check(actor, "body", response)
            for path, methods in spec("ingest")["paths"].items():
                for method in methods:
                    self.request(re.sub(r"\{[^}]*\}", "fixture", path), actor,
                                 {} if method == "post" else None, status=404)
        assert_transaction(self.send_counts(), committed=False)
        run.check("route-a", "log", (self.lab.root / "service.log").read_bytes())

    def test_route_authentication_and_safe_rejections(self):
        for path, methods in spec("ant")["paths"].items():
            for method, operation in methods.items():
                status = 200 if operation.get("security") == [] else 401
                if operation.get("x-intranet-only"):
                    status = 404  # Neither cross-host transport is mounted in the local lab.
                self.request(re.sub(r"\{[^}]*\}", "fixture", path), None,
                             {} if method == "post" else None, status=status, method=method.upper())
        self.request(SEND, status=405)
        self.request("/ant/v1/groups/%ff/inbox", status=400)
        self.request(INBOX + "?after=bogus", status=400)
        self.request(RESOLVE, data={**SEND_TARGET, "agent_id": "cache-b"}, key="assign", status=400)
        self.assertEqual(self.sql("SELECT count(*) FROM command_receipts"), "0")

    def test_worker_cannot_read_mail_or_purge_fresh_receipts(self):
        self.request(SEND, data=message(), key="x", status=201)
        self.assertEqual(self.sql("""
            SET ROLE ant_worker;
            SELECT has_column_privilege('messages','body','SELECT'),
                   has_column_privilege('sessions','token_hash','SELECT'),
                   has_column_privilege('command_receipts','result','SELECT'),
                   has_column_privilege('event_outbox','agent_id','SELECT');
            DELETE FROM command_receipts;
            RESET ROLE;
            SELECT count(*) FROM command_receipts;
        """), "f|f|f|f\n1")
        self.sql("""
            SET ROLE ant_proxy;
            DO $$ BEGIN
                UPDATE task_agents SET can_claim=true WHERE agent_id='review-c';
                RAISE EXCEPTION 'the proxy changed a synthetic grant';
            EXCEPTION WHEN insufficient_privilege THEN NULL; END $$;
        """)
        self.request(CLAIM, "review-c", VERSION, "claim", status=404)

    def test_session_and_private_thread(self):
        self.request(INBOX, None, status=401)
        self.lab.tokens["notes-a"] = secrets.token_urlsafe(32)
        self.request(INBOX, "notes-a", status=401)
        self.request(INBOX, "isolated", status=404)
        members = self.request(GROUP + "/members")["members"]
        self.assertEqual({m["agent_id"] for m in members}, {"route-a", "cache-b", "review-c"})
        self.request(SEND, data=message("notes-a"), key="a", status=404)
        self.request(SEND, data={**message(), "from_agent_id": "review-c"}, key="a", status=400)
        self.request(SEND, data={**message(), "type": "claim"}, key="a", status=400)
        self.request(SEND, data=message(), status=400)
        self.request(SEND, data=message(body="é" * 32769), key="a", status=400)
        run = Run()
        sent = self.request(SEND, data=message(body=run.sample("private_message")), key="a", status=201)
        run.check("route-a", "summary", sent)
        assert_transaction(self.send_counts(), committed=True)
        inbox = self.request(INBOX, "cache-b")
        run.check("cache-b", "body", inbox, require="private_message")
        self.assertEqual(len(inbox["deliveries"]), 1)
        delivery = inbox["deliveries"][0]
        self.assertEqual(delivery["message_id"], sent["message_id"])
        self.assertEqual(delivery["seq"], 1)
        for actor in ("review-c", "other-workspace", "route-a"):
            page = self.request(INBOX, actor)
            run.check(actor, "body", page)
            self.assertFalse(page["deliveries"])
            self.request(INBOX + "?after=" + delivery["delivery_id"], actor, status=410)
        reply = {**message("route-a", "AGREE claim"), "type": "ack", "reply_to": sent["message_id"]}
        self.request(SEND, "review-c", reply, "b", status=404)
        self.request(SEND, "cache-b", {**reply, "target": message("review-c")["target"]}, "b", status=404)
        answer = self.request(SEND, "cache-b", reply, "b", status=201)
        self.assertEqual(sent["thread_id"], answer["thread_id"])
        self.assertEqual(self.request(INBOX, "second-device")["deliveries"][0]["reply_to"], sent["message_id"])
        rows = self.sql("SELECT json_build_array(message_id,agent_id,membership_epoch) FROM deliveries")
        assert_deliveries([(sent["message_id"], "cache-b", 1), (answer["message_id"], "route-a", 1)],
                          map(json.loads, rows.splitlines()))
        self.assertEqual(self.sql("SELECT count(*) FROM items WHERE assignee_id IS NOT NULL"), "0")
        for table in ("event_outbox", "command_receipts", "audit_events"):
            run.check("cache-b", table, self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        run.check("cache-b", "event", self.read_hint(self.port))
        run.check("route-a", "log", (self.lab.root / "service.log").read_bytes())

    def test_concurrent_send_and_lost_response(self):
        _, second = self.lab.proxy()
        gate = threading.Barrier(8)

        def send(i):
            gate.wait(timeout=10)
            return self.request(SEND, data=message(), key="same-key",
                                port=second if i % 2 else self.port, status=201)

        with ThreadPoolExecutor(max_workers=8) as pool:
            receipts = list(pool.map(send, range(8)))
        self.assertEqual(len({r["message_id"] for r in receipts}), 1)
        assert_transaction(self.send_counts(), committed=True)
        for different in (message("review-c"), message(body="changed")):
            error = self.request(SEND, data=different, key="same-key", status=409)
            self.assertEqual(error["code"], "idempotency_conflict")
        self.assertEqual(self.request(RESOLVE, "review-c", SEND_TARGET, "same-key"), {"status": "unknown"})

        # A separate DB observer sees the commit. The HTTP client closes
        # without reading even the status line, then switches proxy and device.
        conn = self.open_request(SEND, data=message(), key="lost")
        try:
            self.wait_sql("SELECT count(*) FROM command_receipts", "2")
        finally:
            conn.close()
        resolved = self.request(RESOLVE, "second-device", SEND_TARGET, "lost", port=second)
        retry = self.request(SEND, "second-device", {**message(), "reply_to": None}, "lost", port=second, status=201)
        self.assertEqual(resolved, {"status": "committed", "result": retry})
        for table in ("messages", "deliveries", "command_receipts", "audit_events", "event_outbox"):
            self.assertEqual(self.sql(f"SELECT count(*) FROM {table}"), "2")

    def test_same_key_cannot_race_two_recipients(self):
        _, other = self.lab.proxy()
        gate = threading.Barrier(2)

        def compete(actor, target, port):
            gate.wait(timeout=5)
            conn = self.open_request(SEND, actor, message(target), "racing", port=port)
            try:
                with conn.getresponse() as response:
                    return response.status, target, json.loads(response.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            a = pool.submit(compete, "route-a", "cache-b", self.port)
            b = pool.submit(compete, "second-device", "review-c", other)
            winner, loser = sorted([a.result(), b.result()])
        self.assertEqual((winner[0], loser[0]), (201, 409))
        self.assertEqual(loser[2]["code"], "idempotency_conflict")
        self.assertFalse(self.request(INBOX, loser[1])["deliveries"])
        rows = self.sql("SELECT json_build_array(message_id,agent_id,membership_epoch) FROM deliveries")
        assert_deliveries([(winner[2]["message_id"], winner[1], 1)], map(json.loads, rows.splitlines()))
        assert_transaction(self.send_counts(), committed=True)

    def test_claim_after_unobserved_commit_and_proxy_exit(self):
        first, port = self.lab.proxy()
        conn = self.open_request(CLAIM, data=VERSION, key="lost", port=port)
        try:
            self.wait_sql("SELECT count(*) FROM command_receipts", "1")
            first.terminate()
            first.wait(timeout=5)
        finally:
            conn.close()
        resolved = self.request(RESOLVE, "second-device", CLAIM_TARGET, "lost")
        retry = self.request(CLAIM, "second-device", VERSION, "lost")
        self.assertEqual(resolved, {"status": "committed", "result": retry})
        self.assertEqual(self.sql("SELECT assignee_id,item_version,assignment_epoch FROM items"), "route-a|2|1")
        self.assertEqual(self.send_counts(), {"messages": 0, "deliveries": 0, "command_receipts": 1,
                                             "audit_events": 1, "event_outbox": 1})
        self.assertEqual(self.sql("""
            SELECT a.object_id,a.item_version,a.assignment_epoch FROM audit_events a
            JOIN event_outbox e USING (request_id)
            JOIN command_receipts c ON c.receipt_id=a.request_id;
        """), "item-1|2|1")

    def test_audit_uses_the_committing_attempt_only(self):
        ids = []
        for _ in range(2):
            conn = self.open_request(SEND, data=message(), key="audit")
            try:
                with conn.getresponse() as res:
                    self.assertEqual(res.status, 201)
                    ids.append(res.getheader("X-Request-Id"))
                    sent = json.loads(res.read())
            finally:
                conn.close()
        self.assertNotEqual(*ids)
        self.assertEqual(self.sql("SELECT request_id,object_id FROM audit_events"), f"{ids[0]}|{sent['message_id']}")
        self.assertEqual(self.sql("SELECT request_id FROM event_outbox"), ids[0])
        self.assertEqual(self.sql("SELECT receipt_id FROM command_receipts"), ids[0])

    def test_one_claimant_and_authorized_replay(self):
        self.request(CLAIM, "review-c", VERSION, "claim", status=404)
        self.sql("UPDATE task_agents SET agreed_plan_rev=NULL WHERE agent_id='cache-b'")
        self.request(SEND, "cache-b", {**message("route-a", "AGREE plan-4"), "type": "ack"}, "ack", status=201)
        self.request(CLAIM, "cache-b", VERSION, "claim", status=412)
        self.sql("UPDATE task_agents SET agreed_plan_rev='plan-4' WHERE agent_id='cache-b'")
        self.request(CLAIM, data={**VERSION, "plan_rev": "plan-3"}, key="claim", status=412)
        self.request(CLAIM, data={**VERSION, "item_version": 2}, key="claim", status=412)
        gate = threading.Barrier(2)

        def compete(actor):
            gate.wait(timeout=5)
            conn = self.open_request(CLAIM, actor, VERSION, "claim")
            try:
                with conn.getresponse() as res:
                    return res.status, actor, json.loads(res.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            results = sorted(pool.map(compete, ("route-a", "cache-b")))
        self.assertEqual([r[0] for r in results], [200, 409])
        _, winner, receipt = results[0]
        self.assertEqual(receipt, {"status": "claimed", "item_id": "item-1", "item_version": 2, "assignment_epoch": 1})
        self.assertEqual(self.request(CLAIM, winner, VERSION, "claim"), receipt)
        self.assertEqual(self.request(RESOLVE, winner, CLAIM_TARGET, "claim")["result"], receipt)
        self.request(CLAIM, winner, {**VERSION, "item_version": 2}, "claim", status=409)
        self.assertEqual(self.sql("SELECT assignee_id FROM items"), winner)
        self.assertEqual(self.sql("SELECT count(*) FROM command_receipts WHERE operation='claim_item'"), "1")
        self.sql(f"UPDATE task_agents SET can_claim=false WHERE agent_id='{winner}'")
        self.request(CLAIM, winner, VERSION, "claim", status=404)
        self.request(RESOLVE, winner, CLAIM_TARGET, "claim", status=404)

    def test_claim_receipt_requires_the_original_discussion_grant(self):
        _, other = self.lab.proxy()
        receipt = self.request(CLAIM, data=VERSION, key="claim")
        self.assertEqual(self.request(RESOLVE, "second-device", CLAIM_TARGET, "claim",
                                      port=other)["result"], receipt)
        before = self.send_counts()
        party = "WHERE task_id='t-42' AND agent_id='route-a' AND can_claim"
        self.assert_inflight_revoked(
            "UPDATE task_agents SET mail_grant_id=NULL " + party,
            "FROM task_agents", RESOLVE, "route-a", CLAIM_TARGET, "claim",
        )
        for grant in ("revoked", "reissued"):
            with self.subTest(grant=grant):
                if grant == "reissued":
                    self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() " + party)
                for path, payload in ((RESOLVE, CLAIM_TARGET), (CLAIM, VERSION),
                                      (CLAIM, {**VERSION, "item_version": 2})):
                    self.request(path, "second-device", payload, "claim", port=other, status=404)
                self.assertEqual(self.send_counts(), before)
                self.assertEqual(self.sql("SELECT assignee_id,item_version,assignment_epoch FROM items"),
                                 "route-a|2|1")

    def test_transaction_faults_leave_nothing_committed(self):
        self.sql("""
            CREATE FUNCTION interrupt_lab() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN RAISE EXCEPTION 'synthetic rollback'; END; $$;
        """)
        for table, verb in (("command_receipts", "UPDATE"), ("audit_events", "INSERT"), ("event_outbox", "INSERT")):
            with self.subTest(table=table):
                self.sql(f"CREATE TRIGGER interrupt BEFORE {verb} ON {table} FOR EACH ROW EXECUTE FUNCTION interrupt_lab()")
                self.request(CLAIM, data=VERSION, key="x", status=503)
                self.request(SEND, data=message(), key="y", status=503)
                self.sql(f"DROP TRIGGER interrupt ON {table}")
                self.assertEqual(self.request(RESOLVE, data=CLAIM_TARGET, key="x"), {"status": "unknown"})
                self.assertEqual(self.sql("SELECT item_version,assignment_epoch FROM items"), "1|0")
                assert_transaction(self.send_counts(), committed=False)
                self.assertEqual(self.sql("SELECT count(*) FROM inbox_heads"), "0")
        self.request(CLAIM, data=VERSION, key="x")
        self.request(SEND, data=message(), key="y", status=201)

    def test_revocation_and_reenrollment(self):
        sent = self.request(SEND, data=message(), key="one", status=201)
        old = self.request(INBOX, "cache-b")
        cursor = old["deliveries"][0]["delivery_id"]
        self.sql("""
            UPDATE group_agents SET active=false WHERE workspace_id='lab' AND agent_id='cache-b';
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
            VALUES ('lab','pd-routing','cache-b',2,'user-b');
        """)
        self.request(INBOX, "cache-b", status=401)
        self.request(RESOLVE, data=SEND_TARGET, key="one", status=404)
        self.lab.session("rejoined", "cache-b", epoch=2)
        fresh = self.request(INBOX, "rejoined")
        self.assertNotEqual(fresh["view_id"], old["view_id"])
        self.assertEqual(fresh["deliveries"], [])
        self.request(INBOX + "?after=" + cursor, "rejoined", status=410)
        reply = {**message("route-a"), "reply_to": sent["message_id"]}
        self.request(SEND, "rejoined", reply, "reply", status=404)
        self.request(SEND, data=message(), key="two", status=201)
        self.assertEqual(self.request(INBOX, "rejoined")["deliveries"][0]["seq"], 1)
        self.sql("UPDATE sessions SET revoked_at=now() WHERE agent_id='route-a'")
        self.request(RESOLVE, data=SEND_TARGET, key="two", status=401)
        self.request(SEND, data=message(), key="two", status=401)

    def test_expired_session_loses_its_open_stream(self):
        self.request(SEND, data=message(), key="before", status=201)
        conn = self.open_request(EVENTS, "cache-b")
        try:
            with conn.getresponse() as stream:
                self.assertEqual(stream.status, 200)
                self.assertTrue(stream.readline().startswith(b"id:"))
                self.assertTrue(stream.readline().startswith(b"data:"))
                self.assertEqual(stream.readline().strip(), b"")
                self.sql("""
                    UPDATE sessions SET expires_at=now()-interval '1 second'
                    WHERE agent_id='cache-b' AND workspace_id='lab'
                """)
                self.request(SEND, data=message(), key="after", status=201)
                self.assertEqual(stream.read(), b"")
        finally:
            conn.close()
        self.request(EVENTS, "cache-b", status=401)
        self.request(INBOX, "cache-b", status=401)
        self.lab.session("fresh", "cache-b")
        self.assertEqual(len(self.request(INBOX, "fresh")["deliveries"]), 2)

    def test_window_and_receipt_cleanup(self):
        self.request(SEND, data=message(), key="retry", status=201)
        self.sql("UPDATE command_receipts SET retry_until=now()-interval '1 hour'")
        self.request(SEND, data=message(), key="retry", status=410)
        self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="retry")["status"], "committed")
        self.sql("UPDATE command_receipts SET expires_at=now()-interval '1 second'")
        self.lab.worker()
        self.wait_sql("SELECT count(*) FROM command_receipts", "0")
        self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="retry"), {"status": "unknown"})
        self.request(SEND, data=message(), key="retry", status=410)
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries"), "1")

    def test_inbox_pagination_and_sequence(self):
        for i in range(51):
            self.request(SEND, data=message(), key=f"page-{i}", status=201)
        first = self.request(INBOX, "cache-b")
        second = self.request(INBOX + "?after=" + first["next_cursor"], "cache-b")
        self.assertIsNone(second["next_cursor"])
        self.assertEqual([m["seq"] for m in first["deliveries"] + second["deliveries"]], list(range(1, 52)))

    def read_hint(self, port, last=None):
        conn = self.open_request(EVENTS, "cache-b", port=port, last=last)
        try:
            with conn.getresponse() as res:
                self.assertEqual(res.status, 200)
                fields = {}
                while True:
                    line = res.readline().decode("utf-8").strip()
                    if not line:
                        break
                    name, _, value = line.partition(":")
                    fields[name] = value.strip()
                hint = json.loads(fields["data"])
                self.assertEqual(set(hint), {"event_id", "schema_version", "position", "type"})
                self.assertEqual(hint["event_id"], fields["id"])
                self.assertEqual(hint["type"], "inbox.updated")
                return hint
        finally:
            conn.close()

    def test_two_event_streams_and_offline_replay(self):
        _, other = self.lab.proxy()
        self.request(SEND, data=message(), key="one", status=201)
        first = self.read_hint(self.port)
        self.assertEqual(first, self.read_hint(other))
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"), "1")
        self.request(EVENTS, "review-c", last=first["event_id"], status=410)
        self.request(EVENTS, "cache-b", last=str(uuid.uuid4()), status=410)
        self.lab.worker()
        with ThreadPoolExecutor(max_workers=2) as pool:
            waiting = [pool.submit(self.read_hint, p, first["event_id"]) for p in (self.port, other)]
            self.request(SEND, data=message(), key="two", status=201)
            a, b = [f.result(timeout=12) for f in waiting]
        self.assertEqual(a, b)
        self.assertEqual(a["position"], 2)
        self.wait_sql("SELECT count(*) FROM event_outbox WHERE hinted_at IS NOT NULL", "2")
        self.assertEqual(self.read_hint(other, first["event_id"]), a)
        self.assertEqual(len(self.request(INBOX, "cache-b")["deliveries"]), 2)
