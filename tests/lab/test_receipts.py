"""D08/D11 and E08. Only disposable PG16, loopback processes and synthetic actors."""

from concurrent.futures import ThreadPoolExecutor
import json
import subprocess
import threading
import time
from urllib.parse import urlencode
import uuid

from knowledge_fixture import METHODS, Source
from sandbox import BIN, ROOT
from test_service import EVENTS, GROUP, INBOX, RESOLVE, SEND, LabCase, message
from tests.isolation.oracle import Run, assert_deliveries


OFFSET = INBOX + "/offset"
THREADS = GROUP + "/threads"
STOP = INBOX + "/automation/stop"
LISTENERS = """
    FROM pg_stat_activity WHERE datname=current_database() AND usename='ant_proxy'
    AND state='idle' AND query LIKE 'LISTEN %ant_wakeup%'
"""
PENDING = "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"


def thread(sent):
    return GROUP + "/threads/" + sent["thread_id"] + "/messages"


def states(sent):
    return SEND + "/" + sent["message_id"] + "/receipts"


def delivery(row):
    return GROUP + "/deliveries/" + row["delivery_id"]


def proof(page):
    return {"view_id": page["view_id"], "next_cursor": page["offset_cursor"]}


def ticket(lease):
    return {k: lease[k] for k in ("operation_id", "lease_epoch")}


def seqs(page):
    return [row["seq"] for row in page["deliveries"]]


class Receipts(LabCase):
    def send(self, key, data=None, actor="route-a", **kwargs):
        return self.request(SEND, actor, data or message(), key, status=201, **kwargs)

    def page(self, actor="cache-b", *, port=None, status=200, **query):
        path = INBOX + ("?" + urlencode(query) if query else "")
        return self.request(path, actor, port=port, status=status)

    def mark(self, row, state, key, actor="cache-b", **kwargs):
        return self.request(delivery(row) + "/receipts", actor, {"state": state}, key, **kwargs)

    def reconcile(self, expected):
        # Compare the entire table with the audience fixed by the test before
        # sending. A projection of today's grants could hide an extra row.
        lines = self.sql("""
            SELECT json_build_array(workspace_id,group_id,message_id,agent_id,membership_epoch)
            FROM deliveries
        """)
        actual = []
        for workspace, group, *row in map(json.loads, lines.splitlines()):
            self.assertEqual((workspace, group), ("lab", "pd-routing"))
            actual.append(row)
        assert_deliveries(expected, actual)

    def assert_clients(self, other, expected, history):
        # Use the actual CLI and console transport/decoder, on different
        # devices and proxies. Neither process receives expected message IDs.
        cli = subprocess.run(
            [BIN / "agentant", "--json", "--non-interactive", "inbox", "pd-routing"],
            env={**self.lab.env, "AGENTANT_URL": f"http://127.0.0.1:{self.port}",
                 "AGENTANT_TOKEN": self.lab.tokens["cache-b"]},
            cwd=ROOT, stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=15,
        )
        console = subprocess.run(
            ["node", "--input-type=module"], cwd=ROOT / "apps/console",
            env={**self.lab.env, "AGENTANT_LAB_ORIGIN": f"http://127.0.0.1:{other}",
                 "AGENTANT_LAB_TOKEN": self.lab.tokens["tablet"]},
            text=True, capture_output=True, timeout=15, input="""
                import { connect } from './src/api.ts'
                const origin = process.env.AGENTANT_LAB_ORIGIN
                const transport = (path, init) => {
                    const url = new URL(path, origin)
                    if (url.origin !== origin || !url.pathname.startsWith('/ant/v1/')) throw Error()
                    return fetch(url, init)
                }
                const life = new AbortController()
                const client = await connect(process.env.AGENTANT_LAB_TOKEN, life.signal,
                                             () => life.abort(), transport)
                const rows = await client.inbox()
                const { threads } = await client.conversations()
                const { messages } = await client.conversation(threads[0].thread_id)
                console.log(JSON.stringify({
                    inbox: rows.map(r => [r.message_id, r.delivery_id, r.state]),
                    latest: threads.map(t => t.latest.message_id),
                    timeline: messages.map(m => m.message_id),
                }))
                life.abort()
            """,
        )
        for proc in (cli, console):
            self.assertFalse(any(t in proc.stdout + proc.stderr for t in self.lab.tokens.values()))
            self.assertEqual(proc.returncode, 0, "Client could not decode the shared inbox")
        rows = json.loads(cli.stdout)["deliveries"]
        projection = [[r["message_id"], r["delivery_id"], r["state"]] for r in rows]
        self.assertCountEqual(projection, expected)
        view = json.loads(console.stdout)
        self.assertCountEqual(view["inbox"], expected)
        self.assertEqual(view["latest"], [history[-1], expected[0][0]])
        self.assertEqual(view["timeline"], history)

    def test_conversation_history_is_a_read_only_view_of_authorized_sent_and_received_mail(self):
        self.request(THREADS, self.lab.owner("a"), status=401)
        self.request(THREADS, "isolated", status=404)
        for params in ("limit=0", "limit=51", "agent_id=cache-b", "after=bad"):
            self.request(THREADS + "?" + params, status=400)
        self.assertEqual(self.request(THREADS)["threads"], [])

        sent = self.send("no-answer", message(body="问题" * 120))
        root = self.send("public", {**message(), "target": {"kind": "group", "id": "pd-routing"}})
        task = self.send("task", {**message(), "target": {"kind": "task", "id": "t-42"}})
        public = self.request(THREADS, "review-c")
        self.assertEqual([t["thread_id"] for t in public["threads"]], [root["thread_id"]])
        branch = self.send("private", {**message("route-a", "Private answer"), "type": "answer",
                                       "reply_to": root["message_id"]}, "cache-b")
        # Even the count, preview and activity order must ignore an invisible reply.
        self.assertEqual(self.request(THREADS, "review-c"), public)
        self.request(THREADS + "?after=" + branch["message_id"], "review-c", status=410)
        # The original group post is still readable, but no longer anchors
        # the thread for the two participants who can see the reply.
        self.request(THREADS + "?after=" + root["message_id"], status=410)
        self.assertEqual(self.request(THREADS + "?after=" + root["message_id"], "review-c")["threads"], [])
        self.assertEqual(self.request(THREADS, "other-workspace")["threads"], [])
        first = self.request(THREADS + "?limit=2")
        self.assertEqual((first["group_id"], first["agent_id"], first["membership_epoch"]),
                         ("pd-routing", "route-a", 1))
        chat, work = first["threads"]
        self.assertEqual((chat["scope"], chat["message_count"], chat["thread_id"]),
                         ("group", 2, root["thread_id"]))
        self.assertEqual(chat["latest"]["target"], {"kind": "agent", "id": "route-a"})
        self.assertEqual((chat["latest"]["preview"], chat["latest"]["from_agent_id"]),
                         ("Private answer", "cache-b"))
        self.assertEqual((work["task_id"], work["scope"]), ("t-42", "task"))
        self.assertEqual(first["next_cursor"], task["message_id"])
        last = self.request(THREADS + "?after=" + first["next_cursor"])
        unanswered, = last["threads"]
        self.assertEqual(unanswered["thread_id"], sent["thread_id"])
        self.assertEqual(unanswered["latest"]["preview"], "问题" * 80)
        self.assertIsNone(last["next_cursor"])
        self.request(thread(root) + "?order=bad", status=400)
        newest = self.request(thread(root) + "?order=desc&limit=1")
        self.assertEqual(newest["next_cursor"], branch["message_id"])
        self.assertEqual(newest["messages"][0]["created_at"], chat["latest"]["created_at"])
        older = self.request(thread(root) + "?order=desc&after=" + newest["next_cursor"])
        self.assertEqual([m["message_id"] for m in older["messages"]], [root["message_id"]])
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE state<>'queued'"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM inbox_pages"), "0")

        # A device checkpoint may empty the inbox, not the conversation list.
        self.request(OFFSET, "cache-b", proof(self.page()), "save")
        self.assertEqual(self.page()["deliveries"], [])
        self.assertEqual(len(self.request(THREADS, "cache-b")["threads"]), 3)
        self.sql("UPDATE task_agents SET mail_grant_id=NULL WHERE agent_id='route-a'")
        self.request(THREADS + "?after=" + first["next_cursor"], status=410)
        self.assertEqual([t["thread_id"] for t in self.request(THREADS)["threads"]],
                         [root["thread_id"], sent["thread_id"]])
        self.sql("UPDATE deliveries SET state='revoked' WHERE agent_id='route-a'")
        self.assertEqual(self.request(THREADS)["threads"][0], public["threads"][0])

    def test_t11_one_inbox_per_letter_per_recipient_and_private_branch(self):
        run = Run()
        _, other = self.lab.proxy()
        self.lab.session("tablet", "cache-b")
        private = self.send("intro", message(body=run.sample("private_message")))
        listener = self.stream(other, "tablet", None)
        last = self.hint(listener, 1)
        listener.close()
        root, = self.page()["deliveries"]
        self.assertEqual((root["message_id"], root["state"]), (private["message_id"], "queued"))
        self.assertEqual((root["asset_refs"], root["context_refs"]), ([], []))
        for actor in ("review-c", "other-workspace", "isolated"):
            for path in (thread(private), states(private)):
                run.check(actor, "body", self.request(path, actor, status=404))
        group = {**message(), "target": {"kind": "group", "id": "pd-routing"}}
        one = self.send("one", group)
        two = self.send("two", {**group, "thread_id": one["thread_id"]}, port=other)
        self.assertEqual(one, self.send("one", group, "second-device", port=other))
        _, first, second = self.page()["deliveries"]
        self.assertEqual([r["message_id"] for r in (first, second)], [one["message_id"], two["message_id"]])
        self.assertEqual(self.page("tablet", port=other)["deliveries"][2]["delivery_id"], second["delivery_id"])
        for outsider in ("route-a", "review-c", "other-workspace"):
            self.mark(second, "received", "intrusion", outsider, status=404)
        self.mark(second, "read", "early", status=409)
        initial = self.mark(second, "received", "saved")
        self.mark(second, "done", "early-done", status=409)
        self.mark(second, "read", "opened", "tablet", port=other)
        branch = self.send("reply", {**message("route-a", run.sample("private_message")),
                                     "type": "answer", "reply_to": two["message_id"]}, "cache-b")
        self.assertEqual(self.page(pending="true")["deliveries"][-1]["state"], "read")
        self.assertEqual(self.mark(second, "done", "processed", "tablet")["state"], "done")
        self.assertEqual(self.mark(second, "received", "saved", "tablet", port=other), initial)
        self.assertEqual(self.mark(second, "read", "late")["state"], "done")
        self.mark(second, "read", "saved", status=409)
        self.mark(second, "declined", "terminal", status=409)
        self.mark(root, "declined", "skip")
        self.assertEqual(seqs(self.page(pending="true")), [2])
        self.assertEqual(seqs(self.page("review-c", pending="true")), [1, 2])
        self.assert_clients(other, [[row["message_id"], row["delivery_id"], state]
                                    for row, state in ((root, "declined"), (first, "queued"), (second, "done"))],
                            [one["message_id"], two["message_id"], branch["message_id"]])
        # Detach and reattach a notification-only subscriber. Even repeated
        # hints cannot run a handler or add a second delivery.
        for port in (self.port, other):
            listener = self.stream(port, "tablet", last)
            for position in (2, 3):
                self.hint(listener, position)
            listener.close()
        self.assertEqual(self.sql("SELECT count(*) FROM mail_processing"), "0")
        for sent, expected in ((one, "queued"), (two, "done")):
            rows = self.request(states(sent))["receipts"]
            self.assertEqual({r["agent_id"]: r["state"] for r in rows}, {"cache-b": expected, "review-c": "queued"})
            for row in rows:
                self.assertEqual(self.request(states(sent), row["agent_id"])["receipts"], [row])
                times = [row[t] for t in ("received_at", "read_at", "closed_at")]
                if row["state"] == "done":
                    self.assertTrue(all(times) and times == sorted(times))
                else:
                    self.assertEqual(times, [None] * 3)
        view = self.request(thread(one), "review-c")
        run.check("review-c", "body", view)
        self.assertEqual([m["message_id"] for m in view["messages"]], [one["message_id"], two["message_id"]])
        self.request(thread(one) + "?after=" + branch["message_id"], "review-c", status=410)
        self.request(states(branch), "review-c", status=404)
        start = self.request(thread(one) + "?limit=2")
        self.assertEqual(start["next_cursor"], two["message_id"])
        self.assertTrue(all("delivery_id" not in m for m in start["messages"]))
        end = self.request(thread(one) + "?after=" + start["next_cursor"], port=other)
        self.assertIsNone(end["next_cursor"])
        self.assertEqual(end["messages"][0]["reply_to"], two["message_id"])
        run.check("route-a", "body", end, require="private_message")
        self.assertEqual(self.sql("SELECT count(*) FROM device_offsets"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "6")
        self.reconcile([(private["message_id"], "cache-b", 1), (branch["message_id"], "route-a", 1)] +
                       [(s["message_id"], actor, 1) for s in (one, two) for actor in ("cache-b", "review-c")])

    def test_offsets_need_contiguous_saved_pages_and_survive_session_rotation(self):
        _, other = self.lab.proxy()
        for alias in ("desktop", "new-window"):
            args = {"device_id": "lab-b", "group_id": "pd-routing", "agent_id": "cache-b"}
            issued = self.request("/ant/v1/sessions", self.lab.owner("b"), args, alias, status=201)
            self.lab.tokens[alias] = issued.pop("token")
        for i in range(3):
            self.send(f"direct-{i}")
        for query in ("limit=0", "limit=51", "wait_ms=3001", "device_id=lab-b", "task_id=..", "pending=invalid"):
            self.request(INBOX + "?" + query, "desktop", status=400)
        first = self.page("desktop", limit=1)
        second = self.page("desktop", limit=1, after=first["next_cursor"], port=other)
        third = self.page("new-window", limit=1, after=second["next_cursor"])
        self.assertEqual([seqs(p) for p in (first, second, third)], [[1], [2], [3]])
        self.assertIsNone(third["next_cursor"])
        self.assertIsNotNone(third["offset_cursor"])
        self.assertEqual(first["offset_cursor"], first["next_cursor"])
        self.request(OFFSET, "desktop", proof(second), "jump", status=409)
        self.request(OFFSET, "cache-b", proof(first), "forged", status=410)
        self.page("cache-b", limit=1, after=first["next_cursor"], status=410)
        self.page("desktop", pending="true", after=first["next_cursor"], status=410)
        self.page("desktop", task_id="t-42", after=first["next_cursor"], status=410)
        for token in (first["deliveries"][0]["delivery_id"], self.sql("SELECT event_id FROM event_outbox LIMIT 1")):
            self.request(OFFSET, "desktop", {**proof(first), "next_cursor": token}, "forged", status=410)
        self.request(OFFSET, "desktop", {**proof(first), "seq": 100}, "forge", status=400)
        pending = self.page("desktop", pending="true", limit=1)
        self.assertIsNone(pending["offset_cursor"])
        self.request(OFFSET, "desktop", {**proof(pending), "next_cursor": pending["next_cursor"]}, "pending", status=410)
        self.assertEqual(self.sql("SELECT count(*) FROM device_offsets"), "0")
        for i, page in enumerate((first, second, third), 1):
            ack = self.request(OFFSET, "new-window", proof(page), f"page-{i}", port=other)
            self.assertEqual(ack, {"view_id": first["view_id"], "position": i})
            self.assertEqual(seqs(self.page("desktop")), list(range(i + 1, 4)))
        self.assertEqual(self.request(OFFSET, "desktop", proof(first), "old-page")["position"], 3)
        self.assertEqual(self.request(OFFSET, "desktop", proof(first), "page-1")["position"], 1)
        self.request(OFFSET, "desktop", proof(second), "page-1", status=409)
        self.assertEqual(self.page("desktop")["position"], 3)
        self.assertEqual(seqs(self.page("cache-b")), [1, 2, 3])
        self.assertEqual(seqs(self.page("desktop", pending="true")), [1, 2, 3])
        self.mark(first["deliveries"][0], "declined", "not-mine")
        self.assertEqual(seqs(self.page("desktop", pending="true", after=pending["next_cursor"])), [2, 3])
        self.assertEqual(self.sql("SELECT position FROM device_offsets"), "3")

    def test_reply_requires_a_visible_parent_for_this_recipient(self):
        group = {"kind": "group", "id": "pd-routing"}
        for state in ("revoked", "expired"):
            with self.subTest(state=state):
                sent = self.send(state, {**message(), "target": group})
                parent = sent["message_id"]
                self.sql(f"""UPDATE deliveries SET state='{state}'
                             WHERE message_id='{parent}' AND agent_id='cache-b'""")
                reply = {**message("route-a"), "reply_to": parent}
                before = self.send_counts()
                for extra in ({}, {"thread_id": sent["thread_id"]}):
                    self.request(SEND, "cache-b", {**reply, **extra}, state, status=404)
                self.assertEqual(self.send_counts(), before)
                # The grant is per delivery; retain the other participant's
                # right to answer and the author's right to follow up.
                for actor, target in (("review-c", reply["target"]), ("route-a", group)):
                    follow = self.send("follow-" + state, {**reply, "target": target}, actor)
                    self.assertEqual(follow["thread_id"], sent["thread_id"])

    def test_inflight_reply_rechecks_parent_after_delivery_revocation(self):
        sent = self.send("first")
        before = self.send_counts()
        parent = sent["message_id"]
        self.assert_inflight_revoked(
            f"UPDATE deliveries SET state='revoked' WHERE message_id='{parent}' AND agent_id='cache-b'",
            "permitted_deliveries", SEND, "cache-b", {**message("route-a"), "reply_to": parent}, "reply",
        )
        self.assertEqual(self.send_counts(), before)
        self.send("reply", message("route-a"), "cache-b")

    def test_gaps_expired_pages_task_revocation_and_rejoin(self):
        plain = self.send("plain")
        task = self.send("task", {**message(), "task_id": "t-42"})
        self.send("plain-3")
        self.send("plain-4")
        scoped = self.page(task_id="t-42")
        self.assertEqual(seqs(scoped), [2])
        restricted, = scoped["deliveries"]
        self.mark(restricted, "received", "saved")
        self.request(OFFSET, "cache-b", proof(scoped), "task-view")
        old = self.page(limit=1)
        self.page("review-c", task_id="t-42", status=404)
        self.sql("UPDATE task_agents SET mail_grant_id=NULL WHERE agent_id='cache-b' AND task_id='t-42'")
        self.page(task_id="t-42", status=404)
        self.request(OFFSET, "cache-b", proof(scoped), "task-view", status=404)
        self.mark(restricted, "received", "saved", status=404)
        self.request(states(task), status=404)
        self.request(thread(task), "cache-b", status=404)
        self.page(after=restricted["delivery_id"], status=410)
        self.page(limit=1, after=old["next_cursor"], status=410)
        self.assertEqual(seqs(self.page()), [1, 3, 4])
        expired = self.page(limit=1)
        self.sql("UPDATE inbox_pages SET expires_at=now()-interval '1 second'")
        self.page(limit=1, after=expired["next_cursor"], status=410)
        self.request(OFFSET, "cache-b", proof(expired), "expired", status=410)
        self.assertNotEqual(self.page(limit=1)["offset_cursor"], expired["offset_cursor"])
        before_gap = self.page()
        answer = self.send("reply", {**message("route-a"), "type": "answer",
                                     "reply_to": plain["message_id"]}, "cache-b")
        self.sql("""
            UPDATE deliveries SET state='revoked' WHERE agent_id='cache-b' AND seq=1;
            UPDATE deliveries SET state='expired' WHERE agent_id='cache-b' AND seq=3;
        """)
        remaining, = self.request(thread(plain), "cache-b")["messages"]
        self.assertEqual(remaining["message_id"], answer["message_id"])
        self.assertIsNone(remaining["reply_to"])
        self.request(states(plain), status=404)
        # Same final delivery, different page: the endpoint alone cannot
        # prove that the caller observed the current authorized interval.
        self.request(OFFSET, "cache-b", proof(before_gap), "stale", status=410)
        gap = self.page()
        self.assertEqual(seqs(gap), [4])
        self.assertNotEqual(gap["offset_cursor"], before_gap["offset_cursor"])
        self.assertEqual(self.request(OFFSET, "cache-b", proof(gap), "gap")["position"], 4)
        self.assertEqual(seqs(self.page(pending="true")), [4])
        self.sql("UPDATE task_agents SET mail_grant_id=gen_random_uuid() WHERE agent_id='cache-b'")
        self.assertFalse(self.page(task_id="t-42")["deliveries"])
        self.assertNotEqual(self.page()["view_id"], gap["view_id"])
        self.request(OFFSET, "cache-b", proof(gap), "gap", status=410)
        before = self.page()
        self.sql("UPDATE collaboration_groups SET policy_rev=policy_rev+1 WHERE workspace_id='lab'")
        self.request(OFFSET, "cache-b", proof(before), "superseded", status=410)
        old_binding = self.page()
        owner = self.lab.owner("a")
        self.request(GROUP + "/members/user-b", owner, key="remove", method="DELETE")
        self.page(status=401)
        invitation = self.request(GROUP + "/invitations", owner, {"user_id": "user-b"}, "back", status=201)
        self.request(GROUP + "/join", self.lab.owner("b"),
                     {"agent_id": "cache-b", "invitation_id": invitation["invitation_id"]}, "rejoin", status=201)
        self.lab.session("rejoined", "cache-b", epoch=2)
        self.request(OFFSET, "rejoined", proof(old_binding), "old", status=410)
        self.mark(old_binding["deliveries"][0], "received", "former", "rejoined", status=404)
        self.assertFalse(self.page("rejoined", pending="true")["deliveries"])
        self.assertEqual(self.request(THREADS, "rejoined")["threads"], [])
        self.send("fresh")
        self.assertEqual(seqs(self.page("rejoined")), [1])

    def stream(self, port, actor, last):
        conn = self.open_request(EVENTS, actor, port=port, last=last, headers={"Connection": "close"})
        self.addCleanup(conn.close)
        stream = self.enterContext(conn.getresponse())
        self.assertEqual(stream.status, 200)
        return stream

    def hint(self, stream, position):
        ident = stream.readline()
        self.assertTrue(ident.startswith(b"id: "))
        event_id = str(uuid.UUID(ident[4:].decode().strip()))
        data = stream.readline()
        self.assertTrue(data.startswith(b"data: "))
        self.assertEqual(json.loads(data[6:]), {"event_id": event_id, "type": "inbox.updated",
                                               "schema_version": 1, "position": position})
        self.assertEqual(stream.readline(), b"\n")
        return event_id

    def test_t21_real_101_102_interleaving_listener_loss_drain_and_cross_proxy_replay(self):
        second, port = self.lab.proxy()
        self.lab.session("tablet", "cache-b")
        self.request(GROUP + "/tasks", data={"task_id": "t-other", "participants": ["route-a", "cache-b"]},
                     key="other-task")
        worker = self.lab.worker()
        history = [self.send(f"history-{i}") for i in range(100)]
        self.wait_sql(PENDING, "0")
        last = self.sql("SELECT event_id FROM event_outbox WHERE position=100")
        left = self.stream(self.port, "cache-b", last)
        right = self.stream(port, "tablet", last)
        self.wait_sql("SELECT count(*) " + LISTENERS, "2")
        worker.terminate()
        self.assertEqual(worker.wait(timeout=5), 0)
        # Kill only our disposable listeners. There is no worker, so neither
        # Proxy can depend on receiving a wake-up during this outage.
        self.assertEqual(self.sql("SELECT pg_terminate_backend(pid,1000) " + LISTENERS), "t\nt")
        began = time.monotonic()
        task_b = {**message(), "target": {"kind": "task", "id": "t-other"}}
        task_a = {**message(), "task_id": "t-42"}
        sent_b = self.send("b-101", task_b)
        sent_a = self.send("a-102", task_a, port=port)
        self.assertEqual(sent_a, self.send("a-102", task_a, "second-device"))
        ids = [self.hint(left, pos) for pos in (101, 102)]
        self.assertEqual(ids, [self.hint(right, pos) for pos in (101, 102)])
        self.wait_sql("SELECT count(*) " + LISTENERS, "2")
        self.assertEqual(self.sql(PENDING), "2")
        a = self.page(task_id="t-42")
        b = self.page(task_id="t-other")
        self.assertEqual((seqs(a), seqs(b)), ([102], [101]))
        self.assertNotEqual(a["view_id"], b["view_id"])
        self.assertEqual(self.request(OFFSET, "cache-b", proof(a), "a", port=port)["position"], 102)
        self.assertFalse(self.page(task_id="t-42")["deliveries"])
        self.assertEqual(seqs(self.page(task_id="t-other")), [101])
        self.assertEqual(seqs(self.page("tablet", task_id="t-42", port=port)), [102])
        self.assertEqual(self.sql("SELECT count(*) FROM deliveries WHERE state='queued'"), "102")
        # Legacy full-inbox pagination remains independent of both task views.
        first = self.page()
        self.assertEqual(first["next_cursor"], first["deliveries"][-1]["delivery_id"])
        more = self.page(after=first["next_cursor"])
        self.assertEqual(seqs(first) + seqs(more), list(range(1, 101)))
        self.request(OFFSET, "cache-b", proof(first), "global-1")
        self.request(OFFSET, "cache-b", proof(more), "global-2")
        self.assertEqual(seqs(self.page()), [101, 102])
        # Commit on one process, discard the HTTP response and retry after
        # its rolling drain on the other process and device.
        latest, = a["deliveries"]
        lost = self.open_request(delivery(latest) + "/receipts", "cache-b", {"state": "received"}, "lost", port)
        try:
            self.wait_sql("SELECT state FROM deliveries WHERE seq=102", "received")
            second.terminate()
            self.assertEqual(second.wait(timeout=6), 0)
        finally:
            lost.close()
        self.assertEqual(self.mark(latest, "received", "lost", "tablet")["state"], "received")
        self.assertEqual(self.sql("SELECT count(*) FROM action_receipts WHERE operation='delivery_receipt'"), "1")
        _, replacement = self.lab.proxy()
        self.assertEqual(self.hint(self.stream(replacement, "tablet", ids[0]), 102), ids[1])
        self.lab.worker()
        self.wait_sql(PENDING, "0")
        self.assertEqual(self.request(OFFSET, "cache-b", proof(b), "b", port=replacement)["position"], 101)
        self.assertFalse(self.page(task_id="t-other")["deliveries"])
        self.assertEqual(seqs(self.page("tablet", task_id="t-other")), [101])
        self.sql("DELETE FROM event_outbox WHERE position=101")
        self.request(EVENTS, "cache-b", last=ids[0], port=replacement, status=410)
        self.assertEqual(seqs(self.page(pending="true", task_id="t-other", port=replacement)), [101])
        restored, = self.page(pending="true", task_id="t-42", port=replacement)["deliveries"]
        self.assertEqual((restored["delivery_id"], restored["state"]), (latest["delivery_id"], "received"))
        self.assertLess(time.monotonic() - began, 60)
        self.reconcile([(s["message_id"], "cache-b", 1) for s in [*history, sent_b, sent_a]])

    def test_live_pins_gate_author_recipient_inherited_replies_pages_and_replays(self):
        run = Run()
        a, b = self.lab.owner("a"), self.lab.owner("b")
        # Use an actual separately reviewed synthetic release and directed card.
        draft = {"kind": "method", "name": "Windows", "body": "Align the intervals",
                 "verification": "Compare boundaries", "counterexample": "Warm-up included",
                 "audience": ["route-a", "cache-b"], "reviewer": "cache-b"}
        created = self.request(GROUP + "/assets/drafts", data=draft, key="method", owner=a)
        pin = {k: created[k] for k in ("asset_id", "version")}
        reviews = GROUP + "/reviews"
        self.request(reviews, data={**pin, "action": "submit"}, key="submit", owner=a)
        packet = self.request(f"{reviews}/{pin['asset_id']}/versions/{pin['version']}", "cache-b", owner=b)
        self.request(reviews, "cache-b", {**pin, "action": "approve", "review_digest": packet["review_digest"]},
                     "approve", owner=b)
        card = self.request(GROUP + "/contexts", data={
            "task_id": "t-42", "goal": run.sample("targeted_card"), "audience": {"kind": "agents", "ids": ["cache-b"]},
        }, key="card")
        data = {**message(body=run.sample("private_message")), "task_id": "t-42",
                "asset_refs": [{"source_id": "library", **pin}],
                "context_refs": [{"id": card["context_id"], "version": card["version"]}]}
        sent = self.send("both", data)
        page = self.page(task_id="t-42")
        row, = page["deliveries"]
        authored, = self.request(thread(sent))["messages"]
        for projection in (row, authored):
            for field in ("asset_refs", "context_refs"):
                self.assertEqual(projection[field], data[field])
        self.mark(row, "received", "saved")
        reply = self.send("reply", {**message("route-a"), "type": "answer", "reply_to": sent["message_id"]}, "cache-b")
        self.assertEqual(len(self.request(thread(sent))["messages"]), 2)
        self.request(reviews, data={**pin, "action": "withdraw"}, key="withdraw", owner=a)
        for actor in ("route-a", "cache-b", "review-c"):
            self.assertEqual(self.request(THREADS, actor)["threads"], [])
            for path in (thread(sent), states(sent), states(reply)):
                run.check(actor, "revoked", self.request(path, actor, status=404))
            self.assertFalse(self.page(actor, pending="true")["deliveries"])
        self.mark(row, "received", "saved", status=404)
        self.request(OFFSET, "cache-b", proof(page), "withdrawn", status=410)
        card_only = self.send("card-only", {**data, "asset_refs": []})
        self.request(GROUP + "/contexts/" + card["context_id"], key="revoke", method="DELETE",
                     headers={"If-Match": "1"})
        for actor in ("route-a", "cache-b"):
            self.request(thread(card_only), actor, status=404)
            self.request(states(card_only), actor, status=404)
        for table in ("inbox_pages", "action_receipts", "audit_events", "event_outbox"):
            run.check("route-a", "audit", self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        run.check("route-a", "log", (self.lab.root / "service.log").read_bytes())

    def test_poll_and_lost_audit_roll_back_receipt_and_offset(self):
        _, other = self.lab.proxy()
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(self.page, wait_ms=3000)
            sent = self.send("during-poll", port=other)
            page = waiting.result(timeout=8)
        row, = page["deliveries"]
        self.assertEqual(row["message_id"], sent["message_id"])
        for state in ("queued", "expired", "revoked", "AGREE"):
            self.mark(row, state, "bad", status=400)
        self.request(delivery(row) + "/receipts", "cache-b", {"state": "received", "agent_id": "cache-b"},
                     "bad", status=400)
        self.sql("""
            CREATE FUNCTION omit_log() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;
            CREATE TRIGGER omit BEFORE INSERT ON audit_events FOR EACH ROW EXECUTE FUNCTION omit_log();
        """)
        self.mark(row, "received", "fault", status=503)
        self.request(OFFSET, "cache-b", proof(page), "fault", status=503)
        self.sql("DROP TRIGGER omit ON audit_events")
        self.assertEqual(self.sql("""
            SELECT state,received_at IS NULL,(SELECT count(*) FROM device_offsets),
                   (SELECT count(*) FROM action_receipts) FROM deliveries
        """), "queued|t|0|0")
        self.mark(row, "received", "fault")
        self.request(OFFSET, "cache-b", proof(page), "fault")
        lookup = {"operation": "action", "group_id": "pd-routing", "action": "delivery_receipt",
                  "target": f"deliveries/{row['delivery_id']}/receipts"}
        self.assertEqual(self.request(RESOLVE, "cache-b", lookup, "fault"), {"status": "committed"})
        self.assertEqual(self.request(RESOLVE, "review-c", lookup, "fault"), {"status": "unknown"})

    def provision_runtime(self):
        # No application API creates this fixture. Only the explicitly
        # enumerated synthetic windows may use the bounded processing API.
        self.sql("""
            INSERT INTO mail_automation (workspace_id,group_id,agent_id,membership_epoch,owner_id,policy_rev,
                    sender_id,sender_epoch,runtime_sessions,tools_restricted,replay_safe,
                    max_rounds,hourly_calls,hourly_units,units_per_call,expires_at)
            SELECT 'lab','pd-routing','cache-b',1,'user-b',1,'route-a',1,array_agg(session_id),
                   true,true,1,3,6,2,now()+interval '1 hour'
            FROM sessions WHERE workspace_id='lab' AND group_id='pd-routing' AND agent_id='cache-b';
        """)

    def test_t16_preapproved_citation_survives_only_while_both_can_read(self):
        _, port = self.lab.ingest()
        src = Source(self, METHODS, port)
        revision = src.publish()
        self.provision_runtime()
        self.sql(f"UPDATE mail_automation SET evidence_run='{src.run}', evidence_asset='method'")
        self.send("ask")
        self.send("next")
        one, two = self.page()["deliveries"]
        path = delivery(one)
        first = ticket(self.request(path + "/lease", "cache-b", {}, "get"))
        read = path + "/processing?" + urlencode(first)
        question = self.request(read, "cache-b")
        asset = {"source_id": METHODS, "asset_id": "method", "version": revision}
        self.assertEqual(question["evidence"]["asset"], asset)
        self.assertIn("verify identical request sets", question["evidence"]["body"])
        self.assertEqual(set(question["evidence"]), {"asset", "kind", "body"})
        self.assertEqual(question["evidence"]["kind"], "method")
        self.request(read, "route-a", status=404)
        answer = {**first, "action": "answer", "body": "Check both request sets."}
        self.request(path + "/processing", "cache-b", {**answer, "asset_refs": []}, "forged", status=400)
        result = self.request(path + "/processing", "cache-b", answer, "send")
        reply, = self.page("route-a")["deliveries"]
        self.assertEqual((reply["message_id"], reply["asset_refs"]), (result["message_id"], [asset]))
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox WHERE protected_message IS NOT NULL"), "1")
        job = ticket(self.request(delivery(two) + "/lease", "cache-b", {}, "next-lease"))
        self.sql("UPDATE mail_automation SET evidence_run=NULL,evidence_asset=NULL")
        self.request(delivery(two) + "/processing?" + urlencode(job), "cache-b", status=403)
        self.sql(f"UPDATE mail_automation SET evidence_run='{src.run}', evidence_asset='method'")
        self.sql("UPDATE source_catalog SET granted_agents=ARRAY['cache-b'] WHERE source_id='git-methods'")
        self.assertFalse(self.page("route-a")["deliveries"])
        self.request(delivery(two) + "/processing?" + urlencode(job), "cache-b", status=403)
        self.request(delivery(two) + "/processing", "cache-b", {**answer, **job}, "new", status=403)
        self.request(path + "/processing", "cache-b", answer, "send", status=403)
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM permitted_events WHERE agent_id='route-a'"), "0")

    def test_t16_invalid_evidence_does_not_debit_or_expand_runtime_access(self):
        _, port = self.lab.ingest()
        src = Source(self, METHODS, port, readers=["cache-b"])
        src.publish()
        self.provision_runtime()
        self.send("ask")
        row, = self.page()["deliveries"]
        for name in ("method", "skill", "private"):
            self.sql(f"UPDATE mail_automation SET evidence_run='{src.run}',evidence_asset='{name}'")
            self.request(delivery(row) + "/lease", "cache-b", {}, name, status=403)
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "0")
        self.assertEqual(self.sql("""
            SELECT has_column_privilege('ant_proxy','mail_automation','evidence_run','UPDATE'),
                   has_column_privilege('ant_proxy','mail_processing','evidence_asset','UPDATE')
        """), "f|f")

    def test_t16_dual_notifications_one_lease_stable_operation_and_one_atomic_answer(self):
        _, other = self.lab.proxy()
        self.lab.session("tablet", "cache-b")
        run = Run()
        sent = self.send("question", message(body=run.sample("private_message")))
        row, = self.page()["deliveries"]
        path = delivery(row)
        lease, process = path + "/lease", path + "/processing"
        self.request(lease, "cache-b", {}, "first", status=403)
        self.request(lease, "cache-b", {"enabled": True}, "forged", status=400)
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_proxy','mail_automation','INSERT'),
                   has_column_privilege('ant_proxy','mail_automation','runtime_sessions','UPDATE'),
                   has_table_privilege('ant_worker','mail_processing','SELECT')
        """), "f|f|f")
        self.provision_runtime()
        self.lab.session("unlisted", "cache-b")
        self.request(lease, "unlisted", {}, "first", status=403)
        self.sql("UPDATE mail_automation SET tools_restricted=false")
        self.request(lease, "cache-b", {}, "first", status=403)
        self.sql("UPDATE mail_automation SET tools_restricted=true")
        self.assertEqual(self.hint(self.stream(self.port, "cache-b", None), 1),
                         self.hint(self.stream(other, "tablet", None), 1))
        gate = threading.Barrier(2)

        def acquire(actor, port):
            gate.wait(timeout=5)
            conn = self.open_request(lease, actor, {}, "claim-" + actor, port)
            try:
                with conn.getresponse() as response:
                    return response.status, actor, json.loads(response.read())
            finally:
                conn.close()

        with ThreadPoolExecutor(max_workers=2) as pool:
            results = [pool.submit(acquire, "cache-b", self.port), pool.submit(acquire, "tablet", other)]
            won, lost = sorted(f.result() for f in results)
        self.assertEqual((won[0], lost[0]), (200, 409))
        holder, old = won[1:]
        successor = lost[1]
        self.assertEqual(self.request(lease, holder, {}, "claim-" + holder, port=other), old)
        self.assertEqual(self.sql("SELECT count(*),sum(units) FROM mail_attempts"), "1|2")
        read = process + "?" + urlencode(ticket(old))
        run.check("cache-b", "body", self.request(read, holder), require="private_message")
        self.request(read, successor, status=409)
        self.sql("UPDATE mail_processing SET expires_at=now()-interval '1 second'")
        answer = {"action": "answer", "body": "Match the window and verify the denominator"}
        self.request(process, holder, {**ticket(old), **answer}, "old", status=409)
        new = self.request(lease, successor, {}, "takeover")
        self.assertEqual((new["operation_id"], new["lease_epoch"]), (old["operation_id"], 2))
        self.request(lease, holder, {}, "claim-" + holder, status=409)
        self.request(read, holder, status=409)
        body = {**ticket(new), **answer}
        self.request(process, holder, body, "wrong-window", status=409)
        self.request(process, successor, {**body, "target": message("review-c")["target"]}, "wide", status=400)
        self.request(process, successor, {**body, "body": "é" * 2049}, "large", status=400)
        self.sql("""
            CREATE FUNCTION omit_hint() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN RETURN NULL; END $$;
            CREATE TRIGGER omit BEFORE INSERT ON event_outbox FOR EACH ROW EXECUTE FUNCTION omit_hint();
        """)
        self.request(process, successor, body, "once", status=503)
        self.sql("DROP TRIGGER omit ON event_outbox")
        self.assertEqual(self.sql("SELECT outcome,(SELECT count(*) FROM messages) FROM mail_processing"), "leased|1")
        result = self.request(process, successor, body, "once")
        self.assertEqual(self.request(process, successor, body, "once", port=other), result)
        self.request(process, successor, body, "again", status=409)
        self.request(lease, successor, {}, "takeover", status=409)
        self.request(lease, holder, {}, "duplicate", status=409)
        self.assertEqual(self.sql("SELECT count(*),sum(units) FROM mail_attempts"), "2|4")
        reply, = self.page("route-a")["deliveries"]
        self.assertEqual((reply["type"], reply["reply_to"], reply["thread_id"], reply["message_id"]),
                         ("answer", sent["message_id"], sent["thread_id"], result["message_id"]))
        self.assertEqual(self.page()["deliveries"][0]["state"], "queued")
        self.reconcile([(sent["message_id"], "cache-b", 1), (result["message_id"], "route-a", 1)])
        self.assertEqual(self.sql("SELECT count(*) FROM event_outbox"), "2")

    def test_t16_sender_rounds_rolling_limits_stop_and_unknown_outcome(self):
        self.provision_runtime()
        root = self.send("one")
        self.send("two", {**message(), "thread_id": root["thread_id"]})
        self.send("other")
        self.send("unknown-sender", message(), "review-c")
        self.send("ack", {**message(), "type": "ack"})
        self.send("task", {**message(), "task_id": "t-42"})
        self.send("group", {**message(), "target": {"kind": "group", "id": "pd-routing"}})
        one, two, other, *denied = self.page()["deliveries"]
        for row in denied:
            self.request(delivery(row) + "/lease", "cache-b", {}, "forbidden", status=403)
        job = self.request(delivery(one) + "/lease", "cache-b", {}, "lease")
        self.request(delivery(two) + "/lease", "cache-b", {}, "round", status=429)
        self.sql("UPDATE mail_automation SET hourly_units=3")
        path = delivery(other)
        self.request(path + "/lease", "cache-b", {}, "units", status=429)
        self.sql("UPDATE mail_automation SET hourly_units=6,hourly_calls=1")
        self.request(path + "/lease", "cache-b", {}, "calls", status=429)
        self.sql("UPDATE mail_attempts SET charged_at=now()-interval '61 minutes'")
        self.request(delivery(two) + "/lease", "cache-b", {}, "round", status=429)
        retry = self.request(path + "/lease", "cache-b", {}, "calls")
        unknown = {**ticket(retry), "action": "uncertain"}
        self.assertEqual(self.request(path + "/processing", "cache-b", unknown, "unknown")["status"], "uncertain")
        self.request(path + "/lease", "cache-b", {}, "do-not-repeat", status=409)
        self.request(STOP, "cache-b", {}, "stop", status=403)
        self.request(STOP, "cache-b", {}, "stop", owner=self.lab.owner("a"), status=403)
        stopped = self.request(STOP, "cache-b", {}, "stop", owner=self.lab.owner("b"))
        self.assertEqual(stopped, {"status": "notify_only"})
        self.request(delivery(one) + "/lease", "cache-b", {}, "lease", status=403)
        self.request(delivery(one) + "/processing", "cache-b",
                     {**ticket(job), "action": "answer", "body": "too late"}, "late", status=403)
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "2")

    def test_t16_manual_answer_completion_and_policy_change_fence_inflight_work(self):
        self.provision_runtime()
        first = self.send("one")
        self.send("two")
        self.send("three")
        rows = self.page()["deliveries"]
        jobs = [self.request(delivery(row) + "/lease", "cache-b", {}, "lease") for row in rows]
        self.send("manual", {**message("route-a"), "type": "answer", "reply_to": first["message_id"]}, "cache-b")
        self.mark(rows[1], "declined", "decline")
        for i, (row, grant) in enumerate(zip(rows, jobs, strict=True)):
            if i == 2:
                self.sql("UPDATE collaboration_groups SET policy_rev=policy_rev+1 WHERE workspace_id='lab'")
            status = 403 if i == 2 else 409
            path = delivery(row) + "/processing"
            self.request(path + "?" + urlencode(ticket(grant)), "cache-b", status=status)
            self.request(path, "cache-b", {**ticket(grant), "action": "answer", "body": "late"},
                         "late", status=status)
        self.assertEqual(self.sql("SELECT count(*) FROM messages WHERE kind='answer'"), "1")

    def test_non_idempotent_expiry_requires_reconciliation_not_another_lease(self):
        self.provision_runtime()
        self.sql("UPDATE mail_automation SET replay_safe=false")
        self.send("question")
        row, = self.page()["deliveries"]
        path = delivery(row)
        old = self.request(path + "/lease", "cache-b", {}, "old")
        self.sql("""
            UPDATE mail_processing SET expires_at=now()-interval '1 second';
            UPDATE mail_automation SET replay_safe=true
        """)
        denied = self.request(path + "/lease", "cache-b", {}, "retry")
        self.assertEqual(denied, {**ticket(old), "delivery_id": row["delivery_id"], "status": "uncertain"})
        self.request(path + "/lease", "cache-b", {}, "again", status=409)
        self.assertEqual(self.sql("SELECT count(*) FROM mail_attempts"), "1")
