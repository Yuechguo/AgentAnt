"""D23 client ledger, independent of the data directories and the WAL stream."""

import base64
from contextlib import contextmanager
from dataclasses import dataclass
import hashlib
import json
from uuid import UUID

from tests.ha.local import EVENTS, opened, record, request, require, wait_for

GROUP = "/ant/v1/groups/pd-routing"
SEND = GROUP + "/messages"
INBOX = GROUP + "/inbox"
CLAIM = GROUP + "/tasks/t-42/items/item-1/claim"
RESOLVE = "/ant/v1/operations/resolve"
VERSION = {"plan_rev": "plan-4", "item_version": 1}
ASSIGNED = {"status": "claimed", "item_id": "item-1", "item_version": 2, "assignment_epoch": 1}
PENDING = "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"

# Compare both sides before any retries. Mutable transport hints, admission
# counters and generated page cursors are not durable business outcomes.
TABLES = (
    "collaboration_groups", "group_members", "group_agents", "sessions", "owner_logins",
    "tasks", "task_agents", "task_topics", "plan_revisions", "agreements", "items",
    "threads", "thread_members", "messages", "mail_pins", "deliveries", "inbox_heads", "device_offsets",
    "command_receipts", "action_receipts", "identity_events", "audit_events", "event_outbox",
    "revocation_log", "source_bindings", "source_readers", "source_catalog", "source_withdrawals",
    "source_reader_revocations", "source_retirements",
    "source_previews", "source_runs", "published_versions", "source_objects", "ingest_calls",
    "site_keys", "job_runs", "job_batches", "job_attempts", "job_results", "job_resources",
)


def snapshot(lab):
    # A single statement, full multisets (not an inner join hiding missing
    # records). Neither the snapshots nor the HTTP bodies go to stdout.
    fields = []
    for table in TABLES:
        row = "to_jsonb(t)-'hinted_at'-'token_hash'"
        fields.append(f"'{table}',(SELECT coalesce(jsonb_agg({row} ORDER BY {row}),'[]') FROM {table} t)")
    return json.loads(lab.sql("SELECT jsonb_build_object(" + ",".join(fields) + ")"))


@dataclass(frozen=True)
class Write:
    key: str
    path: str
    data: dict | None
    actor: str = "route-a"
    status: int = 200
    owner: bool = False

    @property
    def digest(self):
        return hashlib.sha256(self.key.encode()).hexdigest()


def letter(key, to="cache-b", *, pin=None):
    data = {"target": {"kind": "agent", "id": to}, "type": "info", "body": "synthetic " + key}
    if to == "cache-b":
        data["task_id"] = "t-42"
    if pin:
        data["asset_refs"] = [pin]
    return Write(key, SEND, data, status=201)


def read_hint(stream, position):
    ident, data = stream.readline(1024), stream.readline(1024)
    require(ident.startswith(b"id: ") and data.startswith(b"data: ")
            and stream.readline(1024) == b"\n", "missing SSE frame")
    event = str(UUID(ident[4:].decode().strip()))
    require(json.loads(data[6:]) == {"event_id": event, "position": position,
            "schema_version": 1, "type": "inbox.updated"}, "unsafe or out-of-order SSE")
    return event


class Client:
    def __init__(self, lab, port):
        self.tokens = lab.tokens
        self.port = port
        self.accepted = {}  # key -> intent, committing HTTP request ID, received result
        self.unknown = {}   # key -> original intent, never a speculative success
        self.sent = []      # serial request order, NOT the order of later resolution
        self.events = []
        self.done = None
        self.uploads = {}
        self.asset = None
        self.asset_digest = None

    def http(self, path, actor="route-a", data=None, key=None, **options):
        return request(self.port, self.tokens[actor], path, data, key, **options)[1]

    def call(self, cmd, *, status=None):
        return request(self.port, self.tokens[cmd.actor], cmd.path, cmd.data, cmd.key,
                       method="DELETE" if cmd.data is None else "POST", status=status or cmd.status,
                       owner=self.tokens["owner-a"] if cmd.owner else None)

    def commit(self, cmd):
        require(cmd.key not in self.accepted and cmd.key not in self.unknown, "reused client intent")
        ident, result = self.call(cmd)
        if cmd.path == SEND:
            self.sent.append(cmd.key)
        self.accepted[cmd.key] = (cmd, ident, result)
        return result

    def in_flight(self, cmd):
        require(cmd.path == SEND and cmd.key not in self.accepted and cmd.key not in self.unknown,
                "invalid in-flight send")
        self.sent.append(cmd.key)
        self.unknown[cmd.key] = cmd
        return opened(self.port, self.tokens[cmd.actor], cmd.path, cmd.data, cmd.key)

    def drop_reply(self, lab, cmd):
        # The independent observer only witnesses COMMIT, never supplies the
        # missing ID/result to the client. Read no HTTP status or response.
        with self.in_flight(cmd):
            wait_for(lambda: lab.sql(f"""
                SELECT count(*) FROM command_receipts WHERE operation='send_message'
                  AND key_hash=decode('{cmd.digest}','hex') AND result IS NOT NULL
            """) == "1", "unobserved send never committed")
        record("unknown", boundary="committed_http_reply_discarded")

    def resolve(self, cmd, status=200):
        lookup = {"operation": "send_message", "group_id": "pd-routing"}
        if cmd.path == CLAIM:
            lookup.update(operation="claim_item", task_id="t-42", item_id="item-1")
        return self.http(RESOLVE, "second-device", lookup, cmd.key, status=status)

    def resolve_unknown(self, key, committed):
        cmd = self.unknown.pop(key)
        outcome = self.resolve(cmd)
        if committed:
            require(outcome["status"] == "committed", "committed result missing")
            self.accepted[key] = (cmd, None, outcome["result"])
        else:
            require(outcome == {"status": "unknown"}, "pre-commit request took effect")
            self.sent.remove(cmd.key)
        record("resolved", committed=committed)
        return cmd

    @contextmanager
    def stream(self, actor="cache-b", last=None):
        with opened(self.port, self.tokens[actor], EVENTS, last=last) as conn:
            with conn.getresponse() as reply:
                require(reply.status == 200 and "text/event-stream" in reply.getheader("Content-Type"),
                        "SSE subscription failed")
                yield reply

    def catch_up(self, lab):
        expected = lab.sql("""SELECT event_id FROM event_outbox WHERE workspace_id='lab'
            AND group_id='pd-routing' AND agent_id='cache-b' AND membership_epoch=1
            ORDER BY position""").splitlines()
        require(expected[:len(self.events)] == self.events and len(expected) > len(self.events),
                "no new events or cursor changed")
        with self.stream(last=self.events[-1] if self.events else None) as stream:
            while len(self.events) < len(expected):
                self.events.append(read_hint(stream, len(self.events) + 1))
        require(self.events == expected, "SSE replay differs from durable log")

    def seed(self, lab, *, source_reader=False):
        lab.owner("a")
        self.readers = ["route-a", "cache-b"] + (["review-c"] if source_reader else [])
        self.commit(Write("source", GROUP + "/sources",
                          {"source_id": "git-methods", "readers": self.readers}, owner=True))
        self.commit(letter("first"))
        self.catch_up(lab)
        mail = self.http(INBOX, "cache-b")["deliveries"]
        require(len(mail) == 1 and mail[0]["message_id"] == self.accepted["first"][2]["message_id"],
                "first mail not visible")
        self.done = str(UUID(mail[0]["delivery_id"]))
        self.commit(letter("withdrawn", "review-c"))
        require(len(self.http(INBOX, "review-c")["deliveries"]) == 1, "no pre-revocation access")
        self.model_off()

    def advance(self):
        for state in ("received", "read", "done"):
            result = self.commit(Write(state, f"{GROUP}/deliveries/{self.done}/receipts",
                                       {"state": state}, "cache-b"))
            require(result == {"state": state, "delivery_id": self.done,
                               "message_id": self.accepted["first"][2]["message_id"]},
                    "wrong per-delivery receipt")
        require(self.commit(Write("claim", CLAIM, VERSION)) == ASSIGNED, "claim result changed")
        self.commit(letter("pending"))

    def stage(self, lab, port):
        """One approved, synthetic HTTP batch through the distinct ingest role."""
        site = lab.site("git-methods")

        def post(path, key, body=None, status=200):
            with opened(port, site, "/ingest/v1/" + path, body, key, method="POST") as conn:
                with conn.getresponse() as reply:
                    require(reply.status == status, f"unexpected ingest HTTP {reply.status}")
                    payload = reply.read(65536)
            value = json.loads(payload) if status == 200 else {}
            self.uploads["\\x" + hashlib.sha256(key.encode()).hexdigest()] = value
            return value

        preview = self.commit(Write("preview", GROUP + "/sources/preview",
                                    {"source_id": "git-methods"}, owner=True))["preview_id"]
        claim = post("previews/claim", "site-preview")
        require(claim["preview_id"] == preview, "wrong preview lease")
        data = b"Synthetic D23: align measurement windows."
        digest = hashlib.sha256(data).hexdigest()
        version = hashlib.sha256(b"synthetic D23 revision").hexdigest()
        selected = [{"asset_id": "ha-check", "kind": "method", "locator": "armory/pd/ha-check.md",
                     "digest": digest, "size_bytes": len(data)}]
        manifest = {"source_revision": version, "selected": selected}
        checksum = hashlib.sha256(json.dumps(manifest, sort_keys=True, separators=(",", ":")).encode()).hexdigest()
        post(f"previews/{preview}/manifest", "site-manifest",
             dict(manifest, lease_epoch=claim["lease_epoch"], manifest_digest=checksum), status=204)
        approval = {"preview_id": preview, "manifest_digest": checksum, "ttl_seconds": 1800,
                    "readers": self.readers}
        run = self.commit(Write("approval", GROUP + "/sources/git-methods/approvals",
                                approval, owner=True))["run_id"]
        lease = post("runs/claim", "site-run")
        require(lease["run_id"] == run and lease["selected"] == selected, "wrong upload lease")
        epoch = lease["lease_epoch"]
        result = post(f"runs/{run}/batches", "site-batch",
                      dict(batch_no=0, lease_epoch=epoch, digest=digest, content=base64.b64encode(data).decode()))
        require(result == {"batch_no": 0, "digest": digest}, "batch receipt mismatch")
        post(f"runs/{run}/complete", "site-complete",
             dict(batch_count=1, lease_epoch=epoch, manifest_digest=checksum), status=202)
        self.asset = {"source_id": "git-methods", "asset_id": "ha-check", "version": version}
        self.asset_digest = digest

    def check_reference(self, visible=True, actor="cache-b"):
        path = f"{GROUP}/assets/ha-check/versions/{self.asset['version']}?source_id=git-methods"
        result = self.http(path, actor, status=200 if visible else 404)
        if visible:
            require(all(result[k] == v for k, v in self.asset.items())
                    and hashlib.sha256(result["body"].encode()).hexdigest()
                    == result["digest"] == self.asset_digest,
                    "restored asset version or digest differs")

    def revoke(self):
        with self.stream("review-c") as stream:
            read_hint(stream, 1)
            result = self.commit(Write("remove", GROUP + "/members/user-c", None, "owner-a"))
            require(result["status"] == "removed" and stream.read(1) == b"",
                    "open stream survived revocation")
        self.denied()

    def denied(self):
        self.http(INBOX, "review-c", status=401)
        self.http(EVENTS, "review-c", status=401)
        cmd, _, result = self.accepted["withdrawn"]
        self.http(f"{GROUP}/threads/{result['thread_id']}/messages", "review-c", status=401)
        self.resolve(cmd, status=404)

    def model_off(self):
        self.http("/model/v1/chat/completions", data={"input": "synthetic"}, key="off", status=404)

    def inbox(self, *, degraded=False):
        mail = [self.accepted[key] for key in self.sent
                if self.accepted[key][0].data["target"]["id"] == "cache-b"]
        expected = [result["message_id"] for _, _, result in mail]
        page = self.http(INBOX, "cache-b")["deliveries"]
        require([item["message_id"] for item in page] == expected
                and page[0]["delivery_id"] == self.done and page[0]["state"] == "done"
                and all(item["state"] == "queued" for item in page[1:]),
                "missing or duplicate HTTP inbox rows")
        for seq, (item, (cmd, _, result)) in enumerate(zip(page, mail, strict=True), 1):
            require(item["seq"] == seq and item["thread_id"] == result["thread_id"]
                    and item["body"] == cmd.data["body"]
                    and item["asset_refs"] == cmd.data.get("asset_refs", []), "wrong mail or pin")
        receipts = self.http(f"{SEND}/{expected[0]}/receipts")["receipts"]
        require(len(receipts) == 1 and receipts[0]["delivery_id"] == self.done
                and receipts[0]["agent_id"] == "cache-b" and receipts[0]["state"] == "done"
                and all(receipts[0][f] is not None for f in ("received_at", "read_at", "closed_at")),
                "sender lost per-delivery progress")
        pending = self.http(INBOX + "?pending=true", "cache-b")["deliveries"]
        require([item["message_id"] for item in pending] == expected[1:], "wrong pending set")
        boot = self.http(GROUP + "/context/bootstrap", "cache-b", {"task_id": "t-42"}, "bootstrap")
        items = boot["task"]["items"]
        require(len(items) == 1 and items[0]["assignee_id"] == "route-a"
                and items[0]["plan_rev"] == "plan-4" and items[0]["state"] == "claimed"
                and items[0]["item_version"] == 2 and items[0]["assignment_epoch"] == 1,
                "claim not visible on resume")
        require(boot["unread"] == boot["pending"] == len(pending)
                and boot["knowledge_available"] is (not degraded), "inconsistent bootstrap")

    def replay(self):
        self.denied()
        self.model_off()
        if self.asset:
            self.check_reference()
        for cmd, _, result in self.accepted.values():
            if cmd.key == "withdrawn":
                self.call(cmd, status=404)
                continue
            if cmd.path in (SEND, CLAIM):
                require(self.resolve(cmd) == {"status": "committed", "result": result},
                        "lookup changed an accepted result")
            require(self.call(cmd)[1] == result, "replay changed an accepted result")
        self.inbox()

    def reconcile(self, state):
        require(not self.unknown, "unresolved operations")
        uploads = state["ingest_calls"]
        require(len(uploads) == len(self.uploads)
                and {r["key_hash"]: r["result"] for r in uploads} == self.uploads,
                "ingest receipts differ from client")
        rows = state["command_receipts"] + state["action_receipts"] + state["identity_events"]
        by_key = {r["key_hash"]: r for r in rows}
        require(len(rows) == len(by_key) == len(self.accepted), "receipt count mismatch")
        expected_audit, expected_events, messages, deliveries = set(), set(), set(), set()
        for cmd, ident, result in self.accepted.values():
            receipt = by_key.get("\\x" + cmd.digest)
            require(receipt and receipt["result"] == result and receipt["workspace_id"] == "lab",
                    "receipt differs from independent client")
            request_id = receipt.get("receipt_id", receipt.get("request_id"))
            require(ident is None or ident == request_id, "committing request ID changed")
            if cmd.actor == "owner-a":
                require(receipt["owner_id"] == "user-a" and receipt["action"] == "remove_member",
                        "wrong owner receipt")
                continue
            require((receipt["group_id"], receipt["agent_id"], receipt["membership_epoch"])
                    == ("pd-routing", cmd.actor, 1), "wrong command scope")
            item_version = assignment_epoch = None
            if cmd.path == CLAIM:
                operation, object_id = "claim_item", "item-1"
                item_version, assignment_epoch = 2, 1
                expected_events.add((request_id, "route-a", "item.claimed", None))
            elif cmd.path == SEND:
                require(result["status"] == "accepted", "invalid acceptance")
                mid, thread, target = result["message_id"], result["thread_id"], cmd.data["target"]["id"]
                operation, object_id = "send_message", mid
                messages.add((mid, thread, cmd.actor, 1, target, "\\x" + cmd.digest, cmd.data["body"]))
                deliveries.add((mid, thread, target, 1, "done" if cmd.key == "first" else "queued"))
                expected_events.add((request_id, target, "inbox.updated", thread))
            else:
                operation = {"source": "register_source", "preview": "preview_source",
                             "approval": "approve_source"}.get(cmd.key, "delivery_receipt")
                object_id = request_id
            require(receipt["operation"] == operation, "wrong operation in receipt")
            expected_audit.add((request_id, cmd.actor, 1, operation, object_id, item_version, assignment_epoch))

        def compare(table, fields, expected):
            rows = state[table]
            require(len(rows) == len(expected) and all(
                r["workspace_id"] == "lab" and r["group_id"] == "pd-routing" for r in rows)
                and {tuple(r[f] for f in fields.split()) for r in rows} == expected,
                f"{table} differs from client ledger")

        compare("audit_events", "request_id agent_id membership_epoch operation object_id "
                "item_version assignment_epoch", expected_audit)
        compare("event_outbox", "request_id agent_id kind thread_id", expected_events)
        compare("messages", "message_id thread_id from_agent_id from_epoch to_agent_id key_hash body", messages)
        compare("deliveries", "message_id thread_id agent_id membership_epoch state", deliveries)
        compare("items", "task_id item_id plan_rev assignee_id assignee_epoch item_version assignment_epoch",
                {("t-42", "item-1", "plan-4", "route-a", 1, 2, 1)})
        remove_id = self.accepted["remove"][1]
        compare("revocation_log", "kind request_id", {("member", remove_id), ("binding", remove_id)})
        revoked = [(row["agent_id"], row["membership_epoch"]) for row in state["source_reader_revocations"]]
        require(revoked == ([("review-c", 1)] if self.asset else []), "wrong source revocation set")
        require(any(r["delivery_id"] == self.done and r["state"] == "done" for r in state["deliveries"]),
                "acknowledged delivery lost")
        record("reconciled", receipts=len(rows), ingest_receipts=len(uploads),
               messages=len(messages), deliveries=len(deliveries),
               audit=len(expected_audit), events=len(expected_events), assignment_epoch=1, fences=2+len(revoked))
