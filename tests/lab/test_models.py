"""T14/T15 on a disposable PG16, the Rust process and local synthetic upstream only."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from functools import cache
import json
import uuid

from model_compare import compare, first_frame
from model_lab import CHAT, CONTROL, OUTPUT, USAGE, chat, prepare, selection, upstream
from sandbox import stop_process
from test_service import GROUP, INBOX, SEND, LabCase, message
from tests.contracts.check import component, spec
from tests.isolation.oracle import Run

TRACES = CONTROL + "/traces"


@cache
def model_wire(name):
    return component(spec("model"), name)


class Models(LabCase):
    def setUp(self):
        super().setUp()
        self.ordinary = self.port
        self.run_data = Run()
        self.a = prepare(self.lab)
        self.b, self.c = self.lab.owner("b"), self.lab.owner("c")
        self.mock = self.enterContext(upstream())
        trap = self.enterContext(upstream())
        self.addCleanup(lambda: self.assertEqual(trap.calls, 0))
        self.addCleanup(lambda: self.assertFalse(self.mock.bad_wire.is_set(), "unexpected mock wire fields"))
        self.proxy, self.port = self.lab.proxy(
            **self.mock.env, http_proxy=trap.origin, HTTP_PROXY=trap.origin, ALL_PROXY=trap.origin,
            ANTCOLONY_MODEL_A_REVIEW='{"endpoint":"not-accepted"}',
            ANTCOLONY_TOKEN_FACTORY_REVIEW=json.dumps({
                k: "ref:synthetic" for k in ("deployment_ref", "protocol_ref", "auth_ref", "quota_ref")
            }),
        )

    def configure(self, version, level="off", **kwargs):
        return self.request(CONTROL, data=selection(version, level), owner=self.a, key=str(uuid.uuid4()), **kwargs)

    def private(self, trace_id, **kwargs):
        reply = self.request(TRACES + "/" + trace_id, owner=self.a, **kwargs)
        self.clean(reply)
        return reply

    def clean(self, value):
        self.run_data.check("review-c", "public", value)
        self.assertFalse(self.mock.marker in str(value), "upstream metadata leaked")

    def invoke(self, data=None, *, status=200, key=None, owner="owner-a", **kwargs):
        data = data or chat()
        req = self.open_request(CHAT, data=data, key=key or str(uuid.uuid4()), owner=owner, **kwargs)
        with closing(req), req.getresponse() as response:
            self.assertIn(response.status, status if isinstance(status, tuple) else (status,))
            raw = response.read()
            self.clean(raw)
            self.assertIsNone(response.getheader("X-Private-Upstream"))
            self.assertEqual(response.getheader("Cache-Control"), "no-store")
            result = json.loads(raw)
            schema = "ChatCompletion" if response.status == 200 else "Error"
            self.assertTrue(model_wire(schema).is_valid(result), "invalid model reply")
            identity = result["id" if response.status == 200 else "request_id"]
            self.assertEqual(identity, response.getheader("X-Request-Id"))
            return result

    def read_stream(self, command, done=True):
        req = self.open_request(CHAT, data=chat(command, stream=True), key=str(uuid.uuid4()), owner=self.a)
        with closing(req), req.getresponse() as response:
            self.assertEqual(response.status, 200)
            self.assertEqual(response.getheader("Content-Type"), "text/event-stream")
            raw = response.read()
            self.clean(raw)
            lines = [line for line in raw.splitlines() if line]
            self.assertEqual(b"data: [DONE]" in lines, done)
            if done:
                self.assertTrue(lines and lines.pop() == b"data: [DONE]")
            packets = []
            for line in lines:
                self.assertTrue(line.startswith(b"data: "))
                packet = json.loads(line[6:])
                self.assertTrue(model_wire("ChatChunk").is_valid(packet))
                self.assertEqual(packet["id"], response.getheader("X-Request-Id"))
                packets.append(packet)
            return packets

    def test_switch_origin_owner_grants_blind_and_denied_inputs(self):
        self.invoke(port=self.ordinary, status=404)
        self.assertFalse(self.request(CONTROL, owner=self.a, port=self.ordinary)["available"])
        for env in ({"ANTCOLONY_MODEL_MOCK_ORIGIN": self.mock.origin}, {"ANTCOLONY_MODEL_MOCK": "1"},
                    {**self.mock.env, "ANTCOLONY_MODEL_MOCK_ORIGIN": self.mock.origin + "/arbitrary"}):
            proc, port = self.lab.proxy(**env)
            try:
                self.invoke(port=port, status=404)
            finally:
                stop_process(proc)
        self.request(CONTROL, status=403)
        self.request(CONTROL, owner=self.b, status=403)
        state = self.request(CONTROL, owner=self.a)
        self.assertTrue(state["available"])
        self.assertEqual((state["model"], state["capture"], state["grants"]), (None, "off", []))
        self.assertEqual(state["providers"], {"openai": "disabled", "a": "disabled_invalid",
                                               "token-factory": "disabled_unverified"})
        self.invoke(status=403)
        self.request(CONTROL, "review-c", selection(0), "blind", owner=self.c, status=403)
        self.invoke(actor="review-c", owner=self.c, status=403)
        for level, grants in (("off", []), ("trace", ["model.route"]),
                              ("trace_context", ["model.route", "model.trace"]),
                              ("trace_context", ["model.route", "model.context"])):
            value = {**selection(0, level), "grants": grants}
            self.request(CONTROL, data=value, key=str(uuid.uuid4()), owner=self.a,
                         status=403 if grants else 400)
        receipt = self.request(CONTROL, data=selection(0), key="grant", owner=self.a)
        self.assertEqual(receipt, self.request(CONTROL, data=selection(0), key="grant", owner=self.a))
        self.configure(0, "trace", status=409)
        self.invoke(owner=None, status=403)
        self.invoke(owner=self.b, status=403)
        self.invoke(actor="second-device", status=403)
        self.invoke(actor="notes-a", status=403)
        self.invoke(actor="isolated", status=403)
        for model in ("openai", "a", "token-factory", self.mock.origin):
            self.invoke(chat(model=model), status=403)
        for bad in ({"endpoint": self.mock.origin}, {"owner_id": "user-a"}, {"tools": []},
                    {"messages": [{"role": "system", "content": "lab: secret"}]}, {"max_tokens": 513},
                    {"messages": [{"role": "user", "content": "lab: "}]},
                    {"messages": [{"role": "user", "content": "not a synthetic request"}]}):
            self.invoke(chat(**bad), status=400)
        self.invoke(headers={"X-Upstream-URL": self.mock.origin}, status=400)
        self.request(CHAT + "?endpoint=ignored", data=chat(), key="query", owner=self.a, status=400)
        with upstream() as other:
            _, other_port = self.lab.proxy(**other.env)
            self.invoke(port=other_port, status=403)
            self.assertEqual(other.calls, 0)
        self.assertEqual(self.mock.calls, 0)
        self.assertEqual(self.sql("SELECT count(*) FROM model_fences"), "0")
        self.sql("UPDATE model_routes SET enabled=false")
        self.invoke(status=403)
        self.assertEqual(self.mock.calls, 0)

    def test_ordinary_streamed_and_interrupted_responses(self):
        self.configure(0, "trace")
        result = self.invoke(headers={"Cookie": "synthetic"})
        self.assertEqual(result["choices"][0]["message"], {"role": "assistant", "content": "OK"})
        self.assertEqual(result["usage"], USAGE)
        for command in ("split", "missing"):
            packets = self.read_stream(command)
            content = [c["delta"]["content"] for p in packets for c in p["choices"] if "content" in c["delta"]]
            self.assertEqual(tuple(content), OUTPUT)
            self.assertEqual(packets[-1]["usage"], USAGE if command == "split" else None)
        for command in ("truncate", "oversize", "badusage"):
            self.read_stream(command, done=False)
        self.wait_sql("SELECT count(*) FROM model_traces", "6")
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces WHERE status='completed'"), "3")
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces WHERE prompt_tokens IS NULL"), "4")
        self.assertEqual(self.mock.calls, 6)

    def test_no_redirect_replay_or_retry_and_conservative_accounting(self):
        self.configure(0, "trace")
        _, second = self.lab.proxy(**self.mock.env)
        with ThreadPoolExecutor(max_workers=2) as pool:
            replies = list(pool.map(lambda p: self.invoke(key="one", status=(200, 409), port=p),
                                    (self.port, second)))
        self.assertEqual(sum("choices" in r for r in replies), 1)
        self.assertEqual(self.mock.calls, 1)
        self.assertEqual(self.sql("SELECT tokens,uncertain FROM model_meter"), "10|0")
        result = self.invoke(chat("missing"))
        self.assertIsNone(result["usage"])
        debit = len(chat("missing")["messages"][0]["content"].encode()) + 32 + 32
        self.assertEqual(self.sql("SELECT tokens,uncertain FROM model_meter"), f"{10+debit}|1")
        for command, status in (("redirect", 502), ("error", 502), ("cut", 502),
                                ("limited", 429), ("badusage", 502), ("timeout", 504)):
            before = self.mock.calls
            error = self.invoke(chat(command), key=command, status=status)
            if status >= 500:
                self.assertFalse(error["retryable"])
            self.invoke(chat(command), key=command, status=409, port=second)
            self.assertEqual(self.mock.calls, before + 1)
        self.sql("UPDATE model_routes SET tokens_per_day=1")
        self.invoke(status=429)
        self.sql("""
            UPDATE model_routes SET tokens_per_day=1000000,requests_per_minute=1;
            UPDATE model_meter SET minute_no=minute_no+10;
        """)
        self.invoke(port=second, status=429)
        self.assertEqual(self.sql("SELECT count(*) FROM model_fences"), "8")
        self.assertEqual(self.mock.calls, 8)
        self.assertEqual(self.sql("SELECT uncertain FROM model_meter"), "7")

    def test_stream_capacity_revocation_and_collaboration_survives(self):
        self.configure(0, "trace_context")
        with ExitStack() as stack:
            streams = [first_frame(stack, self.lab, self.port) for _ in range(2)]
            self.invoke(status=429)
            self.request(SEND, data=message(), key="mail", status=201)
            self.assertEqual(len(self.request(INBOX, "cache-b")["deliveries"]), 1)
            self.configure(1, None)
            self.assertTrue(self.mock.wait_for_active(0, timeout=3))
            for stream in streams:
                self.assertFalse(b"[DONE]" in stream.read())
        self.invoke(status=403)
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces"), "0")
        self.assertEqual(self.mock.calls, 2)
        self.request(SEND, data=message(), key="after", status=201)
        self.request(GROUP + "/members")

    def test_parallel_authorized_scopes_and_owner_logout(self):
        scopes = (("route-a", self.a), ("second-device", self.a), ("notes-a", self.a), ("cache-b", self.b))
        ids = {}
        for actor, owner in scopes:
            self.request(CONTROL, actor, selection(0, "trace"), "settings", owner=owner)
            ids[actor] = self.invoke(key="scoped", actor=actor, owner=owner)["id"]
        self.assertEqual(len(set(ids.values())), 4)
        for actor, owner in scopes:
            entries = self.request(TRACES, actor, owner=owner)["traces"]
            self.assertEqual([row["trace_id"] for row in entries], [ids[actor]])
            if actor != "route-a":
                self.private(ids[actor], status=404)
                self.request(TRACES + "/" + ids["route-a"], actor, owner=owner, status=404)
        with ExitStack() as stack:
            stream = first_frame(stack, self.lab, self.port)
            self.sql("UPDATE owner_logins SET revoked_at=now() WHERE owner_id='user-a'")
            self.assertTrue(self.mock.wait_for_active(0, timeout=3))
            self.assertFalse(b"[DONE]" in stream.read())
        self.invoke(status=403)
        self.request(TRACES, owner=self.a, status=403)
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces"), "4")
        self.sql("UPDATE sessions SET revoked_at=now() WHERE agent_id='cache-b'")
        self.invoke(actor="cache-b", owner=self.b, status=401)
        self.assertEqual(self.mock.calls, 5)

    def test_private_redaction_isolation_expiry_and_delete(self):
        self.configure(0)
        marker = self.run_data.sample("model_fragment")
        hint = {"excerpt": "window_ms=31"}
        request = chat("ok window_ms=31 " + marker, context=hint, capture="trace_context")
        self.invoke(request)
        self.assertEqual(self.request(TRACES, owner=self.a)["traces"], [])
        self.configure(1, "trace")
        trace = self.invoke(request)["id"]
        self.assertIsNone(self.private(trace)["context"])
        self.configure(2, "trace_context")
        private = self.invoke(request)["id"]
        self.assertEqual(self.private(private)["context"], {"excerpt": "window_ms=[redacted]", "asset": None})
        failed = self.invoke(chat("ok " + marker, context={"excerpt": marker}))["id"]
        self.assertIsNone(self.private(failed)["context"])
        self.invoke({**request, "capture": "off"})
        items = self.request(TRACES, owner=self.a)["traces"]
        self.assertEqual(len(items), 3)
        self.assertTrue(all("context" not in t and t["usage"] == USAGE for t in items))
        for actor, owner in (("second-device", self.a), ("notes-a", self.a), ("cache-b", self.b)):
            self.invoke(actor=actor, owner=owner, status=403)
            self.assertEqual(self.request(TRACES, actor, owner=owner)["traces"], [])
            self.request(TRACES + "/" + private, actor, owner=owner, status=404)
            self.request(TRACES + "/" + private, actor, owner=owner, method="DELETE", key="no", status=404)
        self.request(TRACES + "/" + private, owner=self.b, status=403)
        self.request(TRACES, status=403)
        self.configure(3, "off")
        self.invoke(request)
        self.assertEqual(len(self.request(TRACES, owner=self.a)["traces"]), 3)
        self.assertIsNone(self.private(private)["context"])
        self.configure(4, None)
        self.invoke(request, status=403)
        # Check both public surfaces and the private store: even there the
        # raw message, rejected excerpt and model output cannot be retained.
        for table in ("model_traces", "model_fences", "model_meter", "action_receipts", "audit_events",
                      "messages", "event_outbox", "source_objects"):
            self.clean(self.sql(f"SELECT row_to_json(t) FROM {table} t"))
        self.clean(self.request(GROUP + "/audit", owner=self.a))
        self.clean(self.request(INBOX, "review-c"))
        recall = self.request(GROUP + "/knowledge/search", "cache-b",
                              {"query": self.run_data.marker("model_fragment")}, "search")
        self.clean(recall)
        self.assertFalse(recall["hits"])
        for name in ("service.log", "postgres.log"):
            self.clean((self.lab.root / name).read_bytes())
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_worker','model_traces','SELECT'),
                   has_table_privilege('ant_ingest','model_traces','SELECT'),
                   has_column_privilege('ant_proxy','model_sessions','mode','UPDATE');
        """), "f|f|f")
        for _ in range(2):
            self.assertEqual(self.private(private, method="DELETE", key="delete")["status"], "deleted")
        self.private(private, status=404)
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces WHERE label IS NOT NULL"), "0")
        self.sql("UPDATE model_traces SET expires_at=now()-interval '1 second'")
        self.private(trace, status=404)
        self.assertEqual(self.request(TRACES, owner=self.a)["traces"], [])
        self.assertEqual(self.sql("SELECT count(*) FROM model_traces"), "0")

    def test_reference_requires_both_live_read_access_and_model_approval(self):
        self.configure(0, "trace_context")
        self.sql(PUBLICATION)
        asset = {"source_id": "git-methods", "asset_id": "model-window", "version": "lab-v1"}
        request = chat("ok build=42", context={"excerpt": "build=42", "asset": asset})
        self.invoke(request, status=403)
        self.sql("""
            INSERT INTO model_publications
                (workspace_id,group_id,source_id,asset_id,version,binding_id,run_id,capture_max,expires_at)
                SELECT workspace_id,group_id,source_id,asset_id,version,binding_id,run_id,2,now()+interval '2 minutes'
                  FROM readable_assets WHERE agent_id='route-a' AND asset_id='model-window';
        """)
        trace = self.invoke(request)["id"]
        self.assertEqual(self.private(trace)["context"], {"excerpt": "build=[redacted]", "asset": asset})
        self.assertEqual(self.sql("""
            SELECT t.expires_at=p.expires_at FROM model_traces t JOIN model_publications p USING (approval_id)
        """), "t")
        self.sql("UPDATE model_publications SET capture_max=1")
        self.assertIsNone(self.private(self.invoke(request)["id"])["context"])
        self.sql("UPDATE model_publications SET capture_max=2")
        self.sql("UPDATE source_catalog SET online=false WHERE source_id='git-methods'")
        self.assertIsNone(self.private(trace)["context"])
        self.invoke(request, status=403)
        self.sql("""
            UPDATE source_catalog SET online=true WHERE source_id='git-methods';
            UPDATE model_publications SET expires_at=now()-interval '1 second';
        """)
        self.assertIsNone(self.private(trace)["context"])
        self.invoke(request, status=403)
        self.assertEqual(self.mock.calls, 2)
        self.sql("DELETE FROM model_publications")
        self.private(trace, status=404)

    def test_smoke_direct_vs_proxy_slow_read_and_cancel(self):
        result = compare(self.lab, self.proxy, self.port, self.mock, samples=2)
        self.assertEqual(set(result["cases"]), {"direct", "off", "trace", "trace_context"})
        self.assertEqual(result["release"]["recovered_slots"], 2)
        self.assertEqual(self.mock.active, 0)


# Publish a synthetic immutable pin in the disposable lab. No collector,
# repository, existing source file, private card or upstream URL is consulted.
PUBLICATION = """
DO $$
DECLARE
    b uuid := gen_random_uuid(); p uuid := gen_random_uuid(); r uuid := gen_random_uuid();
    d text := encode(sha256(convert_to('synthetic method','UTF8')),'hex');
BEGIN
    INSERT INTO source_bindings(binding_id,workspace_id,group_id,source_id)
        VALUES (b,'lab','pd-routing','git-methods');
    INSERT INTO source_readers(binding_id,agent_id,membership_epoch) VALUES (b,'route-a',1);
    INSERT INTO source_previews(preview_id,binding_id,generation,policy_rev,source_revision,manifest_digest,selected)
        SELECT p,b,0,policy_rev,'lab-v1',d,jsonb_build_array(jsonb_build_object('digest',d))
          FROM collaboration_groups WHERE workspace_id='lab' AND group_id='pd-routing';
    INSERT INTO source_runs(run_id,preview_id,approved_by,expires_at)
        VALUES (r,p,'user-a',now()+interval '1 hour');
    INSERT INTO job_attempts(run_id,lease_epoch,holder,phase,finished_at,outcome)
        VALUES (r,1,gen_random_uuid(),'indexing',now(),'published');
    INSERT INTO job_resources(run_id,lease_epoch) VALUES (r,1);
    INSERT INTO job_results(run_id,lease_epoch) VALUES (r,1);
    INSERT INTO source_objects(run_id,batch_no,asset_id,kind,locator,digest,body)
        VALUES (r,0,'model-window','method','lab',d,'synthetic method');
    UPDATE job_runs SET state='published',lease_epoch=1 WHERE run_id=r;
    INSERT INTO published_versions VALUES ('lab','pd-routing','git-methods','lab-v1',r);
    UPDATE source_bindings SET published=r WHERE binding_id=b;
END $$;
"""
