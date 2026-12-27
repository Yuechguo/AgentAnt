"""D30: real loopback processes, synthetic outbox rows, disposable PostgreSQL only."""

import base64
import hashlib
from http.client import HTTPConnection, IncompleteRead
import json
import select
import signal
import socket
import subprocess
import time
import unittest
import uuid

from sandbox import DB, disposable, stop_process


LISTENERS = """
    FROM pg_stat_activity
    WHERE datname=current_database() AND usename='ant_proxy'
      AND state='idle' AND query LIKE 'LISTEN %ant_wakeup%'
"""
PENDING = "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"


class Notifications(unittest.TestCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        self.sql = self.lab.sql
        self.proxy, self.port = self.lab.proxy()

    def wait_for(self, condition, reason, *, seconds=12):
        deadline = time.monotonic() + seconds
        while time.monotonic() < deadline:
            if condition():
                return
            time.sleep(0.05)
        self.fail(reason)

    def probe(self, statement):
        """Hold a disposable listener or lock until the test sends the final command."""
        proc = subprocess.Popen(
            ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-h", self.lab.root, "-p", "5432",
             "-U", "lab_admin", "-d", DB, "-c", statement, "-f", "-"],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True,
            env={**self.lab.env, "PGAPPNAME": "notification-probe"},
        )
        self.addCleanup(stop_process, proc)
        self.addCleanup(proc.stdin.close)
        self.wait_for(lambda: self.sql("""
            SELECT count(*) FROM pg_stat_activity WHERE application_name='notification-probe'
              AND query<>'' AND state IN ('idle','idle in transaction')
        """) == "1", "PostgreSQL probe not ready")
        return proc

    @staticmethod
    def batch(count, *, hinted=False, version=1, workspace="lab", epoch=1):
        # Same locked counter as the business writer, but deliberately reverse
        # both insertion and wake-up order. No deliveries or receipts to mutate.
        marker = "now()" if hinted else "NULL"
        return f"""
            WITH head AS (
                INSERT INTO inbox_heads (workspace_id,group_id,agent_id,membership_epoch,last_position)
                VALUES ('{workspace}','pd-routing','cache-b',{epoch},{count})
                ON CONFLICT (workspace_id,group_id,agent_id,membership_epoch)
                DO UPDATE SET last_position=inbox_heads.last_position+EXCLUDED.last_position
                RETURNING last_position
            )
            INSERT INTO event_outbox (workspace_id,group_id,agent_id,membership_epoch,position,
                                     kind,request_id,created_at,hinted_at,schema_version)
            SELECT '{workspace}','pd-routing','cache-b',{epoch},n,
                   CASE WHEN n%2=1 THEN 'inbox.updated' ELSE 'item.claimed' END,
                   gen_random_uuid(),now()-n*interval '1 millisecond',{marker},{version}
            FROM head, generate_series(last_position-{count}+1,last_position) n
            ORDER BY n DESC;
        """

    def subscribe(self, port=None, *, actor="cache-b", last=None, status=200, slow=False):
        port = port or self.port
        conn = HTTPConnection("127.0.0.1", port, timeout=10)
        self.addCleanup(conn.close)
        if slow:
            # Cap the negotiated segment size before the handshake too. A tiny
            # receive window alone can leave a multi-MiB loopback send buffer.
            conn.sock = socket.socket()
            conn.sock.setsockopt(socket.IPPROTO_TCP, socket.TCP_MAXSEG, 512)
            conn.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
            conn.sock.settimeout(10)
            conn.sock.connect(("127.0.0.1", port))
        headers = {"Authorization": "Bearer " + self.lab.tokens[actor], "Connection": "close"}
        if last is not None:
            headers["Last-Event-ID"] = last
        conn.request("GET", "/ant/v1/events", headers=headers)
        response = self.enterContext(conn.getresponse())
        self.assertEqual(response.status, status)
        if status == 200:
            self.assertIn("text/event-stream", response.getheader("Content-Type"))
        elif status == 410:
            self.assertEqual(json.loads(response.read())["code"], "resync_required")
        return response

    def hint(self, stream, position):
        id_line = stream.readline()
        self.assertTrue(id_line.startswith(b"id: "), id_line)
        event_id = str(uuid.UUID(id_line[4:].decode().strip()))
        data = stream.readline()
        self.assertTrue(data.startswith(b"data: "))
        self.assertEqual(json.loads(data[6:]), {
            "event_id": event_id, "schema_version": 1, "position": position,
            "type": "inbox.updated" if position % 2 else "item.claimed",
        })
        self.assertEqual(stream.readline(), b"\n")
        return event_id

    def control_then_eof(self, stream, reason):
        # Control frames must not manufacture a cursor or a business event.
        self.assertEqual(stream.readline(), b": " + reason + b"\n")
        self.assertRegex(stream.readline(), rb"^retry: [1-9]\d*\n$")
        self.assertEqual(stream.readline(), b"\n")
        self.assertEqual(stream.read(), b"")

    def test_worker_publishes_one_opaque_tag_per_pending_binding_epoch(self):
        tap = self.probe("LISTEN ant_wakeup")
        self.sql(self.batch(3) + self.batch(2, workspace="other") + """
            UPDATE group_agents SET active=false
             WHERE workspace_id='lab' AND group_id='pd-routing' AND agent_id='cache-b';
            INSERT INTO group_agents(workspace_id,group_id,agent_id,membership_epoch,owner_id)
            VALUES ('lab','pd-routing','cache-b',2,'user-b');
        """ + self.batch(1, epoch=2) + self.batch(1, epoch=2, hinted=True))
        self.assertEqual(self.sql("""
            SET ROLE ant_worker;
            SELECT string_agg(column_name,',' ORDER BY ordinal_position)
              FROM information_schema.columns WHERE table_name='pending_wakeups';
            SELECT count(*),count(DISTINCT route),min(octet_length(route)) FROM pending_wakeups;
            SELECT has_column_privilege('group_agents','view_id','SELECT'),
                   has_column_privilege('event_outbox','membership_epoch','SELECT'),
                   has_column_privilege('event_outbox','kind','SELECT'),
                   has_column_privilege('event_outbox','request_id','SELECT'),
                   has_column_privilege('event_outbox','protected_message','SELECT');
        """), "event_id,route\n6|3|32\nf|f|f|f|f")
        views = self.sql("""
            SELECT view_id FROM group_agents WHERE group_id='pd-routing' AND agent_id='cache-b'
        """).splitlines()
        tags = sorted(hashlib.sha256(b"ant-wakeup-v1:" + uuid.UUID(v).bytes).digest() for v in views)
        expected = "v1:" + base64.b64encode(b"".join(tags)).decode("ascii")
        self.lab.worker()
        self.wait_for(lambda: self.sql(PENDING) == "0", "worker did not publish")
        output, _ = tap.communicate("SELECT 1;\n", timeout=5)
        self.assertEqual(tap.returncode, 0)
        self.assertEqual(output.count('Asynchronous notification "ant_wakeup"'), 1)
        self.assertIn(f'with payload "{expected}"', output)
        self.assertEqual(self.sql("SELECT count(*) FROM pending_wakeups"), "0")

    def test_only_targeted_streams_catch_up_before_legacy_broadcast(self):
        self.wait_for(lambda: self.sql("SELECT count(*) " + LISTENERS) == "1", "LISTEN missing")
        self.lab.session("tablet", "cache-b")
        self.lab.worker()
        self.wait_for(lambda: self.sql("""
            SELECT EXISTS (SELECT FROM pg_stat_activity WHERE usename='ant_worker' AND state='idle')
        """) == "t", "worker not ready")
        a, b = self.subscribe(), self.subscribe(actor="tablet")
        unrelated = self.subscribe(actor="other-workspace")
        # Leave a readable but already hinted row in another workspace with
        # the same agent name. A broadcast (including on malformed input)
        # would expose the extra read before the 2 s reconciliation timer.
        self.sql("BEGIN;" + self.batch(1) + self.batch(1, workspace="other", hinted=True) +
                 "NOTIFY ant_wakeup, 'v1:malformed'; COMMIT;")
        first = self.hint(a, 1)
        self.assertEqual(self.hint(b, 1), first)
        self.assertFalse(select.select([unrelated], [], [], 0.2)[0])
        self.sql("NOTIFY ant_wakeup")
        self.assertNotEqual(self.hint(unrelated, 1), first)

    def test_live_subscribers_survive_lost_listen_worker_pause_and_restart(self):
        _, other = self.lab.proxy()
        self.lab.session("tablet", "cache-b")
        a = self.subscribe()
        b = self.subscribe(other, actor="tablet")
        self.wait_for(lambda: self.sql("SELECT count(*) " + LISTENERS) == "2", "LISTEN missing")
        worker = self.lab.worker()
        self.sql(self.batch(1))
        self.assertEqual(self.hint(a, 1), self.hint(b, 1))
        self.wait_for(lambda: self.sql(PENDING) == "0", "worker did not publish")
        started = time.monotonic()
        worker.send_signal(signal.SIGSTOP)
        try:
            # Terminate only these two disposable LISTEN backends. Commit and
            # lose a wake-up before either proxy can reinstall its listener.
            self.assertEqual(self.sql(f"""
                SELECT pg_terminate_backend(pid,1000) {LISTENERS};
                BEGIN;
                {self.batch(101, hinted=True)}
                SELECT count(*) {LISTENERS};
                NOTIFY ant_wakeup;
                COMMIT;
            """), "t\nt\n0")
            self.wait_for(lambda: self.sql("SELECT count(*) " + LISTENERS) == "2", "LISTEN not restored")
            for pos in range(2, 103):
                self.assertEqual(self.hint(a, pos), self.hint(b, pos))
            # No NOTIFY and no reconnect this time: only reconciliation can win.
            self.sql(self.batch(1))
            self.assertEqual(self.hint(a, 103), self.hint(b, 103))
            self.assertEqual(self.sql(PENDING), "1")
        finally:
            # Crash this disposable worker before it can mark position 103.
            worker.kill()
            worker.wait(timeout=5)
        self.assertEqual(worker.returncode, -signal.SIGKILL)
        self.sql(self.batch(1))
        self.lab.worker()
        self.wait_for(lambda: self.sql(PENDING) == "0", "worker restart left pending events")
        self.assertEqual(self.hint(a, 104), self.hint(b, 104))
        self.assertLess(time.monotonic() - started, 60)

    def test_publish_failure_rolls_back_then_competing_workers_recover(self):
        self.assertEqual(self.sql("""
            SET ROLE ant_worker;
            SELECT has_column_privilege('event_outbox','event_id','SELECT'),
                   has_column_privilege('event_outbox','workspace_id','SELECT'),
                   has_column_privilege('event_outbox','group_id','SELECT'),
                   has_column_privilege('event_outbox','agent_id','SELECT'),
                   has_column_privilege('deliveries','agent_id','SELECT'),
                   has_column_privilege('messages','body','SELECT');
        """), "t|f|f|f|f|f")
        self.sql("REVOKE EXECUTE ON FUNCTION pg_notify(text,text) FROM PUBLIC")
        self.sql(self.batch(257))
        failed = self.lab.worker()
        self.wait_for(lambda: "SQLSTATE 42501" in (self.lab.root / "service.log").read_text(),
                      "notification permission fault never reached")
        self.assertEqual(self.sql(PENDING), "257")
        failed.terminate()
        self.assertEqual(failed.wait(timeout=5), 0)
        self.sql("GRANT EXECUTE ON FUNCTION pg_notify(text,text) TO ant_worker")
        self.lab.worker()
        self.lab.worker()
        self.wait_for(lambda: self.sql(PENDING) == "0", "competing workers did not finish")
        self.assertEqual(self.sql("""
            SELECT sum(n), max(n)<=128 FROM (SELECT count(*) n FROM event_outbox GROUP BY xmin) b;
            SELECT (SELECT count(*) FROM deliveries), (SELECT count(*) FROM command_receipts);
        """), "257|t\n0|0")
        stream = self.subscribe()
        ids = [self.hint(stream, pos) for pos in range(1, 258)]
        self.assertEqual(ids, self.sql("SELECT event_id FROM event_outbox ORDER BY position").splitlines())

    def test_rolling_drain_catches_up_without_worker_then_switches_proxy(self):
        _, other = self.lab.proxy()
        self.sql(self.batch(2))
        stream = self.subscribe()
        first = self.hint(stream, 1)
        second = self.hint(stream, 2)
        self.sql(self.batch(2))
        self.proxy.terminate()
        self.assertEqual(self.proxy.wait(timeout=5), 0)
        third, fourth = self.hint(stream, 3), self.hint(stream, 4)
        self.control_then_eof(stream, b"draining")
        # Resume from the last *processed* ID, not the proxy's buffered tail.
        resumed = self.subscribe(other, last=first)
        self.assertEqual([self.hint(resumed, pos) for pos in range(2, 5)], [second, third, fourth])
        replacement, port = self.lab.proxy()
        fresh = self.subscribe(port, last=third)
        self.assertEqual(self.hint(fresh, 4), fourth)
        replacement.send_signal(signal.SIGINT)
        self.assertEqual(replacement.wait(timeout=5), 0)
        self.control_then_eof(fresh, b"draining")
        self.assertEqual(self.sql(PENDING), "4")

    def test_expired_cursor_and_unknown_schema_stop_incremental_replay(self):
        self.sql(self.batch(1))
        stream = self.subscribe()
        last = self.hint(stream, 1)
        self.subscribe(actor="other-workspace", last=last, status=410)
        self.sql("DELETE FROM event_outbox WHERE position=1; SELECT pg_notify('ant_wakeup','')")
        self.control_then_eof(stream, b"resync_required")
        self.subscribe(last=last, status=410)
        self.sql(self.batch(1))
        fresh = self.subscribe()
        current = self.hint(fresh, 2)
        self.sql(self.batch(1, version=2) + self.batch(1) + "NOTIFY ant_wakeup")
        self.control_then_eof(fresh, b"resync_required")
        self.subscribe(last=current, status=410)

    def test_local_admission_limit_and_idle_stream_drain(self):
        streams = [self.subscribe() for _ in range(128)]
        limited = self.subscribe(status=503)
        self.assertIsNotNone(limited.getheader("Retry-After"))
        self.assertLessEqual(int(self.sql("SELECT count(*) FROM pg_stat_activity WHERE usename='ant_proxy'")), 8)
        _, other = self.lab.proxy()
        self.subscribe(other)
        self.proxy.terminate()
        self.assertEqual(self.proxy.wait(timeout=5), 0)
        for stream in streams:
            self.control_then_eof(stream, b"draining")

    def test_more_streams_do_not_expand_the_database_read_budget(self):
        self.proxy.terminate()
        self.assertEqual(self.proxy.wait(timeout=5), 0)
        _, port = self.lab.proxy(AGENTANT_SSE_MAX_STREAMS="256")
        streams = [self.subscribe(port) for _ in range(256)]
        self.assertIsNotNone(self.subscribe(port, status=503).getheader("Retry-After"))
        self.assertEqual(self.sql("SELECT count(*) " + LISTENERS), "1")
        # Force all readers to wait on the same authorization lock. At most
        # three should reach PG; the other streams must wait outside the pool.
        lock = self.probe("""BEGIN; SELECT FROM collaboration_groups
                             WHERE workspace_id='lab' AND group_id='pd-routing' FOR UPDATE""")
        self.sql(self.batch(1, hinted=True) + "NOTIFY ant_wakeup")
        blocked = """SELECT count(*) FROM pg_stat_activity WHERE usename='ant_proxy'
                       AND state='active' AND wait_event_type='Lock'"""
        self.wait_for(lambda: int(self.sql(blocked)) >= 3, "SSE readers did not reach the lock")
        self.assertEqual(self.sql(blocked), "3")
        lock.communicate("COMMIT;\n", timeout=5)
        self.assertEqual(lock.returncode, 0)
        self.assertEqual(len({self.hint(stream, 1) for stream in streams}), 1)
        self.assertLessEqual(int(self.sql("SELECT count(*) FROM pg_stat_activity WHERE usename='ant_proxy'")), 8)

    def test_slow_transport_ends_without_pinning_another_reader(self):
        # More than a loopback send buffer. All rows are already hinted; no
        # worker can regenerate this backlog or help the reconnecting client.
        self.sql(self.batch(32768, hinted=True))
        slow = self.subscribe(slow=True)
        first = self.hint(slow, 1)
        self.wait_for(lambda: "SSE buffer stalled" in (self.lab.root / "service.log").read_text(),
                      "slow reader never reached the bounded queue", seconds=45)
        penultimate = self.sql("SELECT event_id FROM event_outbox WHERE position=32767")
        self.hint(self.subscribe(last=penultimate), 32768)
        try:
            rest = slow.read()
            self.assertIn(b": resync_required\nretry: ", rest)
        except IncompleteRead as closed:
            # A socket still unwritable after the grace period is shut down.
            rest = closed.partial
        self.assertLess(rest.count(b"data: "), 32767)
        resumed = self.subscribe(last=first)
        self.hint(resumed, 2)
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "32768")
