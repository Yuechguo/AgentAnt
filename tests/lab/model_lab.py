"""Synthetic T14/15 helpers. No caller-configurable host, upstream or database."""

from contextlib import contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import secrets
import socket
import threading
import time
import uuid

MODEL = "openai-mock"
CONTROL = "/ant/v1/groups/pd-routing/models"
CHAT = "/model/v1/chat/completions"
UPSTREAM = "/v1/chat/completions"
USAGE = {"prompt_tokens": 7, "completion_tokens": 3, "total_tokens": 10}
PACE = 0.006
OUTPUT = ("OK", " 比", " 较")
DEMO_PROMPT = "lab: compare window_ms=60000"


def prepare(lab):
    """Explicit administrative ceiling; never part of the normal lab seed."""
    lab.sql("""
        INSERT INTO agents (workspace_id,agent_id,owner_id) VALUES ('lab','notes-a','user-a');
        INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
            VALUES ('lab','pd-routing','notes-a',1,'user-a');
        INSERT INTO model_routes (workspace_id,group_id,enabled,capture_max,requests_per_minute,
                                  tokens_per_day,expires_at)
            VALUES ('lab','pd-routing',true,2,1200,1000000,now()+interval '1 hour');
    """)
    lab.session("notes-a", "notes-a")
    lab.sql("""
        INSERT INTO model_sessions (session_id,mode,capture_max,expires_at)
           SELECT session_id,CASE WHEN agent_id='review-c' THEN 'blind' ELSE 'normal' END,
                  2,expires_at
             FROM sessions WHERE workspace_id='lab' AND group_id='pd-routing';
    """)
    return lab.owner("a")


def selection(version, level="off"):
    grants = ["model.route", "model.trace", "model.context"]
    count = {None: 0, "off": 1, "trace": 2, "trace_context": 3}[level]
    return {"version": version, "model": MODEL if count else None, "capture": level or "off",
            "grants": grants[:count]}


def chat(text="ok", stream=False, **extra):
    return {"model": MODEL, "messages": [{"role": "user", "content": "lab: " + text}],
            "stream": stream, "max_tokens": 32, **extra}


def open_local(port, path, body, *, lab=None, slow=False, method="POST"):
    """For direct timing, never attach either lab credential to the mock."""
    headers = {"Content-Type": "application/json", "Connection": "close"}
    if lab is not None:
        if path not in (CONTROL, CHAT):
            raise ValueError("Only local proxy operations can receive test credentials")
        headers.update({"Authorization": "Bearer " + lab.tokens["route-a"],
                        "X-Owner-Authorization": "Bearer " + lab.tokens["owner-a"],
                        "Idempotency-Key": str(uuid.uuid4())})
    conn = HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        if slow:
            conn.connect()
            conn.sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024)
        conn.request(method, path, None if body is None else json.dumps(body), headers)
        return conn
    except BaseException:
        conn.close()
        raise


class Mock(ThreadingHTTPServer):
    daemon_threads = False
    allow_reuse_address = False

    def __init__(self, *, demo=False):
        super().__init__(("127.0.0.1", 0), Handler)
        self.demo = demo
        self.origin = f"http://127.0.0.1:{self.server_port}"
        self.env = {"ANTCOLONY_MODEL_MOCK": "1", "ANTCOLONY_MODEL_MOCK_ORIGIN": self.origin}
        self.marker = secrets.token_hex(16)
        self.bad_wire = threading.Event()
        self.stopping = threading.Event()
        self.changed = threading.Condition()
        self.calls = self.active = self.disconnected = 0

    def wait_for_active(self, active, timeout=7):
        with self.changed:
            return self.changed.wait_for(lambda: self.active == active, timeout)

    def handle_error(self, *_):
        # Never print request lines, private markers or exception payloads.
        self.bad_wire.set()


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    timeout = 8

    def log_message(self, *_):
        pass

    def do_POST(self):
        server = self.server
        with server.changed:
            server.calls += 1
            server.active += 1
            server.changed.notify_all()
        try:
            self.respond()
        except OSError:
            with server.changed:
                server.disconnected += 1
        finally:
            self.close_connection = True
            with server.changed:
                server.active -= 1
                server.changed.notify_all()

    def headers_for(self, status, mime="application/json"):
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("Connection", "close")
        self.send_header("X-Private-Upstream", self.server.marker)
        if status == 307:
            self.send_header("Location", self.server.origin + "/must-not-follow")
        self.end_headers()

    def event(self, delta=None, *, finish=None, usage=None, split=False):
        choices = [] if delta is None else [{"index": 0, "delta": delta, "finish_reason": finish}]
        obj = {"choices": choices, "usage": usage, "internal": self.server.marker}
        data = ("data: " + json.dumps(obj, ensure_ascii=False) + "\r\n\r\n").encode()
        if split:
            self.wfile.write(data[:3])
            self.wfile.write(data[3:-1])
            data = data[-1:]
        self.wfile.write(data)

    def respond(self):
        n = int(self.headers.get("Content-Length", 0))
        if not 0 < n <= 32768:
            self.server.bad_wire.set()
            return
        req = json.loads(self.rfile.read(n))
        keys = {"model", "messages", "max_tokens", "stream"}
        if req.get("stream"):
            keys.add("stream_options")
        if (self.path != UPSTREAM or set(req) != keys or req.get("model") != MODEL
                or (req["stream"] and req.get("stream_options") != {"include_usage": True})
                or len(req["messages"]) != 1 or set(req["messages"][0]) != {"role", "content"}
                or req["messages"][0]["role"] != "user"
                or any(h in self.headers for h in ("Authorization", "X-Owner-Authorization", "Cookie",
                                                  "Idempotency-Key", "Proxy-Authorization", "X-Request-Id"))):
            self.server.bad_wire.set()
            self.headers_for(400)
            return
        content = req["messages"][0]["content"]
        if self.server.demo and (req["stream"] or content != DEMO_PROMPT):
            # Do not expose the fault-injection commands in an interactive lab.
            self.headers_for(400)
            return
        command = content.removeprefix("lab: ").split()[0]
        if command == "cut":
            return  # Connection closed after acceptance, before response headers.
        if command in ("redirect", "limited", "error"):
            self.headers_for({"redirect": 307, "limited": 429, "error": 500}[command])
            self.wfile.write(json.dumps({"error": self.server.marker}).encode())
            return
        usage = None if command == "missing" else USAGE
        if command == "badusage":
            usage = {**USAGE, "total_tokens": 0}
        if not req["stream"]:
            self.headers_for(200)
            if command == "timeout":
                self.server.stopping.wait(2)
            msg = {"role": "assistant", "content": "OK", "reasoning_content": self.server.marker}
            self.wfile.write(json.dumps({
                "choices": [{"index": 0, "message": msg, "finish_reason": "stop"}],
                "usage": usage, "internal": self.server.marker,
            }).encode())
            return
        self.connection.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 16384)
        self.headers_for(200, "text/event-stream; charset=utf-8")
        self.event({"role": "assistant"})
        if command == "oversize":
            self.wfile.write(b"data: " + b"x" * 17000 + b"\n\n")
            return
        for text in OUTPUT:
            if command == "pace":
                time.sleep(PACE)
            self.event({"content": text, "reasoning_content": self.server.marker}, split=command == "split")
            if command in ("hold", "flood"):
                # The mock will notice a closed TCP stream. It never logs
                # headers, request bodies, upstream frames or response data.
                end = time.monotonic() + 7
                while time.monotonic() < end and not self.server.stopping.is_set():
                    if command == "flood":
                        self.event({"content": "x" * 12000})
                    else:
                        self.event({"content": "."})
                        self.server.stopping.wait(0.04)
                return
        if command == "truncate":
            return
        self.event({}, finish="stop")
        if usage:
            self.event(usage=usage)
        self.wfile.write(b"data: [DONE]\n\n")


@contextmanager
def upstream(*, demo=False):
    with Mock(demo=demo) as server:
        thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.025})
        thread.start()
        try:
            yield server
        finally:
            server.stopping.set()
            server.shutdown()
            thread.join(timeout=3)
