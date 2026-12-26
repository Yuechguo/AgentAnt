"""D03 write reconciliation: T03's synthetic mail mix on disposable local PG16 only."""

import argparse
from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import signal
import sys
import time
from uuid import UUID, uuid4

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tests.ha.local import Candidate, Failure, application_build, require
from tests.isolation.oracle import EXPECTED, SCENARIO, DeliveryMismatch, assert_deliveries
from tests.lab import sandbox

GROUP = "/ant/v1/groups/pd-routing"
PENDING = "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"


def connection(port):
    return closing(HTTPConnection("127.0.0.1", port, timeout=10))


def post(conn, token, i, letter, status=201):
    conn.request("POST", GROUP + "/messages", json.dumps(letter), {
        "Authorization": "Bearer " + token, "Content-Type": "application/json",
        "Idempotency-Key": f"t03-{i}",
    })
    with conn.getresponse() as res:
        require(res.status == status, f"send: expected {status}, got {res.status}")
        result = json.loads(res.read())
        if status == 409:
            require(result["code"] == "idempotency_conflict", "wrong conflict")
        else:
            require(set(result) == {"status", "message_id", "thread_id"} and
                    result["status"] == "accepted", "invalid acceptance")
        return res.getheader("X-Request-Id"), result


def send_many(port, token, letters, indices):
    def send(conn, i):
        return i, post(conn, token, i, letters[i])

    # Reuse four sockets, with at most one outstanding request per socket.
    sent = {}
    with ExitStack() as stack:
        conns = [stack.enter_context(connection(port)) for _ in range(4)]
        pool = stack.enter_context(ThreadPoolExecutor(max_workers=len(conns)))
        for start in range(0, len(indices), len(conns)):
            sent.update(pool.map(send, conns, indices[start:start + len(conns)]))
    return sent


def read_hints(port, token, ids, through):
    """One logical subscription across reconnects; count repeated hints separately."""
    headers = {"Authorization": "Bearer " + token, "Connection": "close"}
    if ids:
        headers["Last-Event-ID"] = ids[-1]
    repeated = 0
    with connection(port) as conn:
        conn.request("GET", "/ant/v1/events", headers=headers)
        with conn.getresponse() as res:
            require(res.status == 200, f"subscribe: HTTP {res.status}")
            while len(ids) < through:
                ident, data = res.readline(), res.readline()
                require(ident.startswith(b"id: ") and data.startswith(b"data: ") and
                        res.readline() == b"\n", "invalid SSE frame")
                event_id = str(UUID(ident[4:].decode().strip()))
                hint = json.loads(data[6:])
                position = hint.pop("position")
                require(type(position) is int and 0 < position <= len(ids) + 1 and
                        hint == {"event_id": event_id, "schema_version": 1, "type": "inbox.updated"},
                        "SSE gap or non-minimal hint")
                if position <= len(ids):
                    require(ids[position - 1] == event_id, "SSE identity changed on replay")
                    repeated += 1
                else:
                    ids.append(event_id)
    return repeated


def drain(lab, worker):
    deadline = time.monotonic() + 60
    while lab.sql(PENDING) != "0":
        require(worker.poll() is None, "notification worker stopped")
        require(time.monotonic() < deadline, "notification backlog did not drain")
        time.sleep(0.25)


def reconcile_database(lab, epochs, letters, singles, sent, hints):
    def rows(table, columns):
        # Whole tables, not joins or recipient filters that can hide stray rows.
        sql = f"SELECT json_build_array(workspace_id,group_id,{columns}) FROM {table}"
        for line in lab.sql(sql).splitlines():
            workspace, group, *values = json.loads(line)
            require((workspace, group) == ("lab", "pd-routing"), f"{table}: wrong scope")
            yield tuple(values)

    def verify(table, columns, expected):
        require(sorted(rows(table, columns)) == sorted(expected), f"{table}: inconsistent rows")

    recipients = tuple(a for a in epochs if a != "route-a")

    def audience(i):
        return ("cache-b",) if i < singles else recipients

    wanted = [(sent[i][1]["message_id"], a, epochs[a]) for i in range(len(letters))
              for a in audience(i)]
    deliveries = sorted(rows("deliveries", "agent_id,seq,message_id,membership_epoch,delivery_id"))
    assert_deliveries(wanted, ((mid, a, e) for a, _, mid, e, _ in deliveries))

    sender = ("route-a", epochs["route-a"])
    operation = (*sender, "send_message", "messages")
    verify("threads", "thread_id,scope,task_id,member_count",
           ((r["thread_id"], letters[i]["target"]["kind"], None, 1 + len(audience(i)))
            for i, (_, r) in sent.items()))
    verify("thread_members", "thread_id,agent_id,membership_epoch",
           ((r["thread_id"], a, epochs[a]) for i, (_, r) in sent.items()
            for a in ("route-a", *audience(i))))
    verify("messages", "message_id,thread_id,from_agent_id,from_epoch,kind,body,reply_to",
           ((r["message_id"], r["thread_id"], *sender, "info", letters[i]["body"], None)
            for i, (_, r) in sent.items()))
    verify("command_receipts", "receipt_id,agent_id,membership_epoch,operation,target,result",
           ((rid, *operation, r) for rid, r in sent.values()))
    verify("audit_events", "request_id,agent_id,membership_epoch,operation,target,object_id",
           ((rid, *operation, r["message_id"]) for rid, r in sent.values()))

    # Only inbox updates exist here. Sequence and event position start at one
    # per recipient, but concurrent sends need not commit in input order.
    messages = {r["message_id"]: (rid, r["thread_id"], letters[i])
                for i, (rid, r) in sent.items()}
    inboxes = {a: [] for a in recipients}
    events = []
    for agent, seq, mid, epoch, did in deliveries:
        require(seq == len(inboxes[agent]) + 1, "non-contiguous inbox sequence")
        rid, thread, letter = messages[mid]
        inboxes[agent].append((seq, did, mid, thread, letter["body"], letter["target"]))
        events.append((agent, epoch, seq, rid, thread, "inbox.updated", hints[agent][seq - 1]))
    verify("event_outbox", "agent_id,membership_epoch,position,request_id,thread_id,kind,event_id", events)
    verify("inbox_heads", "agent_id,membership_epoch,last_seq,last_position",
           ((a, epochs[a], len(mail), len(mail)) for a, mail in inboxes.items()))
    return inboxes


def check_inbox(port, token, expected):
    seen = []
    path = GROUP + "/inbox"
    with connection(port) as conn:
        while True:
            conn.request("GET", path, headers={"Authorization": "Bearer " + token})
            with conn.getresponse() as res:
                require(res.status == 200, f"inbox: HTTP {res.status}")
                page = json.loads(res.read())
            seen.extend((d["seq"], d["delivery_id"], d["message_id"], d["thread_id"], d["body"], d["target"])
                        for d in page["deliveries"])
            if page["next_cursor"] is None:
                break
            require(page["deliveries"] and len(seen) < len(expected), "inbox cursor did not finish")
            path = GROUP + "/inbox?after=" + str(UUID(page["next_cursor"]))
    require(seen == expected, "HTTP inbox differs from reconciled deliveries")


def run(lab, singles, doubles, replays):
    epochs = json.loads(lab.sql("""
        SELECT json_object_agg(agent_id,membership_epoch) FROM current_bindings
        WHERE workspace_id='lab' AND group_id='pd-routing'
    """))
    require(epochs == SCENARIO["membership_epochs"]["pd-routing"], "unexpected initial bindings")
    lab.session("cache-tablet", "cache-b", epoch=epochs["cache-b"])
    _, first = lab.proxy()
    _, second = lab.proxy()
    worker = lab.worker()
    tokens = lab.tokens
    direct = {"kind": "agent", "id": "cache-b"}
    group = {"kind": "group", "id": "pd-routing"}
    total = singles + doubles
    letters = [{"target": direct if i < singles else group, "type": "info", "body": f"synthetic {i}"}
               for i in range(total)]

    # Close the subscription after one hint. Commit all two-recipient sends
    # offline, then resume on the other device. Hints are not deliveries.
    with connection(first) as conn:
        sent = {0: post(conn, tokens["route-a"], 0, letters[0])}
    hints = {"cache-b": [], "review-c": []}
    repeated = read_hints(first, tokens["cache-b"], hints["cache-b"], 1)
    drain(lab, worker)
    worker.terminate()
    require(worker.wait(timeout=5) == 0, "worker shutdown failed")
    sent.update(send_many(first, tokens["route-a"], letters, range(singles, total)))
    require(int(lab.sql(PENDING)) == 2 * doubles, "offline event count mismatch")
    # Time recovery before adding unrelated traffic. Both readers must see
    # the actual event IDs, not just an empty Worker queue.
    restart = time.monotonic()
    worker = lab.worker()
    repeated += read_hints(second, tokens["cache-tablet"], hints["cache-b"], 1 + doubles)
    repeated += read_hints(second, tokens["review-c"], hints["review-c"], doubles)
    drain(lab, worker)
    gap = time.monotonic() - restart
    require(worker.poll() is None and gap <= 60, "offline hints did not recover in 60 seconds")
    sent.update(send_many(first, tokens["route-a"], letters, range(1, singles)))

    # Evenly sample both targets; compare the receipt, not the per-attempt request ID.
    indices = [i * total // replays for i in range(replays)]
    retries = send_many(second, tokens["second-device"], letters, indices)
    require(all(retries[i][1] == sent[i][1] for i in indices), "replay changed receipt")
    with connection(second) as conn:
        post(conn, tokens["second-device"], singles, {**letters[singles], "body": "changed"}, 409)

    repeated += read_hints(first, tokens["cache-b"], hints["cache-b"], total)
    inboxes = reconcile_database(lab, epochs, letters, singles, sent, hints)
    check_inbox(first, tokens["cache-b"], inboxes["cache-b"])
    check_inbox(second, tokens["cache-tablet"], inboxes["cache-b"])
    check_inbox(second, tokens["review-c"], inboxes["review-c"])
    for actor in ("route-a", "other-workspace"):
        check_inbox(first, tokens[actor], [])
    drain(lab, worker)
    return len(sent), sum(map(len, inboxes.values())), repeated, gap


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False, exit_on_error=False)
    parser.add_argument("--small", action="store_true", help="use 90 singles, 10 doubles, 10 replays")
    parser.add_argument("--release", action="store_true", help="use the release Proxy and Worker")
    args, unknown = parser.parse_known_args()
    if unknown:
        parser.error("unexpected options; see --help")
    plan = {"singles": 90, "doubles": 10, "replays": 10} if args.small else SCENARIO["delivery_load"]

    def interrupt(signum, _):
        raise Failure("run timed out" if signum == signal.SIGALRM else "interrupted")

    for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGALRM):
        signal.signal(sig, interrupt)
    signal.alarm(600)
    os.environ.pop("ANTCOLONY_TEST_TEMPLATE", None)
    run_id = uuid4().hex
    profile = "release" if args.release else "debug"
    print(f"D03 synthetic reconciliation: run_id={run_id} reduced={args.small} profile={profile}", flush=True)
    bins = application_build(args.release)
    with sandbox.disposable() as fixture:
        messages, deliveries, repeated, gap = run(Candidate(fixture, bins), **plan)
    signal.alarm(0)
    if not args.small:
        require(EXPECTED["delivery_load"] == {
            "messages": messages, "deliveries": deliveries, "attempts": messages + plan["replays"],
        }, "T03 totals differ from fixture")
    print(f"D03 {'small' if args.small else 'T03'} PASS: messages={messages} deliveries={deliveries} "
          f"replays={plan['replays']} conflict=409 missing=0 extra=0 duplicate=0 "
          f"verified_sse={deliveries} repeated_sse={repeated} gap_hints={2 * plan['doubles']} "
          f"event_gap_ms={gap * 1000:.3f} run_id={run_id}")


if __name__ == "__main__":
    try:
        main()
    except (Failure, DeliveryMismatch) as error:
        sys.exit(f"D03 FAILED: {error}")
    except (Exception, KeyboardInterrupt) as error:
        # Transport, database and decoder exceptions may contain payloads.
        sys.exit(f"D03 FAILED: {type(error).__name__}")
