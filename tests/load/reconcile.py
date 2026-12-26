"""Join first hints to immutable commits, then re-read every inbox over HTTP."""

from concurrent.futures import ThreadPoolExecutor
import csv
import subprocess
import tempfile
from uuid import UUID

from tests.ha.local import record, request, require
from tests.ha.pg16 import connection
from tests.lab import sandbox


# This fixture creates a fresh thread per send, no replies or claims. Sequence
# and position therefore advance together. Match events by request AND epoch;
# a fast hint to a different subscriber is not a success for this slot.
EXPORT = """
COPY (
    SELECT m.workspace_id,m.group_id,encode(m.key_hash,'hex'),m.message_id,m.thread_id,
           m.to_agent_id,(extract(epoch FROM pg_xact_commit_timestamp(m.xmin))*1000000)::bigint,
           c.receipt_id,d.agent_id,d.membership_epoch,d.seq,d.delivery_id,e.event_id
      FROM messages m
      JOIN command_receipts c ON (c.workspace_id,c.group_id,c.agent_id,c.membership_epoch,c.key_hash)
          = (m.workspace_id,m.group_id,m.from_agent_id,m.from_epoch,m.key_hash)
      JOIN audit_events a ON a.request_id=c.receipt_id AND a.operation=c.operation
          AND (a.workspace_id,a.group_id,a.agent_id,a.membership_epoch)
          = (c.workspace_id,c.group_id,c.agent_id,c.membership_epoch)
      JOIN deliveries d ON (d.workspace_id,d.group_id,d.thread_id,d.message_id)
          = (m.workspace_id,m.group_id,m.thread_id,m.message_id)
      JOIN event_outbox e ON (e.workspace_id,e.group_id,e.thread_id,e.agent_id,e.membership_epoch)
          = (d.workspace_id,d.group_id,d.thread_id,d.agent_id,d.membership_epoch)
     WHERE m.from_agent_id='route-a' AND m.from_epoch=1 AND c.operation='send_message'
       AND c.result->>'message_id'=m.message_id::text AND c.result->>'status'='accepted'
       AND c.result->>'thread_id'=m.thread_id::text AND a.object_id=m.message_id::text
       AND e.request_id=c.receipt_id AND e.position=d.seq AND e.kind='inbox.updated'
       AND e.hinted_at IS NOT NULL AND d.state='queued'
) TO STDOUT WITH CSV;
"""


def rows(lab):
    # Do not materialize an unbounded psql stdout or send the rows to the log.
    with tempfile.TemporaryFile(mode="w+", dir=lab.root, encoding="ascii") as exported:
        subprocess.run(["psql", "-XqAt", *connection(lab), "-v", "ON_ERROR_STOP=1", "-d", sandbox.DB],
                       env=lab.env, text=True, input=EXPORT, stdout=exported, stderr=lab.log,
                       timeout=90, check=True)
        exported.seek(0)
        yield from csv.reader(exported)


def inbox(port, token, group, deliveries):
    path = f"/ant/v1/groups/{group}/inbox"
    expected = sorted(deliveries, key=lambda item: item[0])
    index, cursor = 0, ""
    while True:
        _, page = request(port, token, path + cursor)
        for item in page["deliveries"]:
            require(index < len(expected), "extra HTTP delivery")
            seq, ident, slot = expected[index]
            require(item["seq"] == seq == index+1 and item["delivery_id"] == ident
                    and item["message_id"] == slot.message_id and item["thread_id"] == slot.thread_id
                    and item["target"] == slot.target and item["body"] == slot.body
                    and item["from_agent_id"] == "route-a" and item["state"] == "queued",
                    "unexpected HTTP inbox content or order")
            index += 1
        if page["next_cursor"] is None:
            break
        require(page["deliveries"] and index < len(expected), "inbox cursor failed to advance")
        cursor = "?after=" + str(UUID(page["next_cursor"]))
    require(index == len(expected), "HTTP inbox missing accepted deliveries")
    return index


def reconcile(lab, ports, slots, audiences, subscribers):
    by_key = {slot.digest: slot for slot in slots}
    require(len(by_key) == len(slots), "repeated scheduled intent")
    mail = {agent: [] for agent in subscribers}
    seen = set()
    duplicates = 0
    gap_ms = []
    for ws, group, key, mid, tid, direct, stamp, rid, agent, epoch, pos, did, eid in rows(lab):
        slot = by_key.get(key)
        require(slot and ws == "lab" and group == slot.group and epoch == "1"
                and agent in subscribers and direct == (slot.recipient or ""),
                "unknown write, wrong scope or recipient epoch")
        require(slot.status in ("201", "transport", "503"), "rejected request had side effects")
        if slot.message_id is None:
            # A timeout may still commit. Validate this delivery too, without
            # turning the failed HTTP slot into a successful latency sample.
            require(slot.status != "201", "acceptance missing message ID")
            slot.message_id, slot.thread_id = mid, tid
        require((slot.message_id, slot.thread_id) == (mid, tid)
                and (slot.status != "201" or slot.request_id == rid), "receipt mismatch")
        require(stamp and slot.commit in (None, int(stamp)), "invalid PG commit timestamp")
        slot.commit = int(stamp)
        pos = int(pos)
        triple = (mid, agent, int(epoch))
        duplicates += triple in seen
        seen.add(triple)
        mail[agent].append((pos, did, slot))
        for stream in subscribers[agent]:
            hint = stream.history.get(pos)
            if hint is None:
                require(slot.recipient is not None, "hot subscriber missed an event")
                continue
            require(hint[0] == eid, "event did not match the durable recipient and position")
            if slot.recipient:
                slot.hint = hint[1]
            if slot.reconnect is not None:
                # Every device (including the paused reader) must see this
                # specific accepted send, not just some later high-water mark.
                delay = hint[1] - slot.reconnect
                require(slot.entry <= slot.commit <= slot.reconnect and 0 <= delay <= 60_000_000,
                        "disconnected send outside replay window")
                gap_ms.append(delay / 1000)

    committed = [slot for slot in slots if slot.message_id is not None]
    expected = {(s.message_id, agent, 1) for s in committed
                for agent in ([s.recipient] if s.recipient else audiences[s.group])}
    n, d = len(committed), len(expected)
    counts = lab.sql("""SELECT (SELECT count(*) FROM messages),(SELECT count(*) FROM threads),
        (SELECT count(*) FROM thread_members),(SELECT count(*) FROM command_receipts),
        (SELECT count(*) FROM audit_events WHERE operation='send_message'),(SELECT count(*) FROM deliveries),
        (SELECT count(*) FROM event_outbox)""")
    missing, extra = len(expected - seen), len(seen - expected)
    record("delivery_diff", expected=d, actual=len(seen), missing=missing, extra=extra, duplicates=duplicates,
           committed_without_201=sum(s.status != "201" for s in committed))
    require(not (missing or extra or duplicates) and len({s.message_id for s in committed}) == n,
            "missing, extra or duplicate accepted delivery")
    require(list(map(int, counts.split("|"))) == [n, n, n+d, n, n, d, d],
            "orphan or missing durable rows")
    for agent, streams in subscribers.items():
        for stream in streams:
            require(all(pos <= len(mail[agent]) for pos in stream.history), "unmatched SSE position")

    def check(entry):
        group, agent, port = entry
        return inbox(port, lab.tokens[agent], group, mail[agent])

    checks = [(group, agent, ports[i % len(ports)]) for group, agents in audiences.items()
              for i, agent in enumerate(agents)]
    with ThreadPoolExecutor(max_workers=4) as pool:
        recovered = sum(pool.map(check, checks))
    require(recovered == d, "HTTP recovery count mismatch")
    record("recovered", http_deliveries=recovered, inboxes=len(checks),
           gap_hints=len(gap_ms), max_gap_catchup_ms=max(gap_ms, default=None),
           repeated_sse=sum(s.duplicates for streams in subscribers.values() for s in streams))
