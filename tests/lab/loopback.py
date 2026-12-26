"""Small HTTP helpers shared by the synthetic demos and local drills."""

from contextlib import closing, contextmanager
from http.client import HTTPConnection
import json
import time
from uuid import UUID


MIB = 1024 * 1024


class Failure(Exception):
    """Only fixed diagnostic labels, counts and status codes may be reported."""


def require(ok, label):
    if not ok:
        raise Failure(label)


def wait_for(predicate, label, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if predicate():
            return
        time.sleep(0.1)
    raise Failure(label)


@contextmanager
def opened(port, token, path, data=None, key=None, *, method=None, last=None, owner=None):
    headers = {"Authorization": "Bearer " + token, "Connection": "close"}
    if owner is not None:
        headers["X-Owner-Authorization"] = "Bearer " + owner
    if data is not None:
        headers["Content-Type"] = "application/json"
    if key is not None:
        headers["Idempotency-Key"] = key
    if last is not None:
        headers["Last-Event-ID"] = last
    with closing(HTTPConnection("127.0.0.1", port, timeout=10)) as conn:
        conn.request(method or ("GET" if data is None else "POST"), path,
                     None if data is None else json.dumps(data), headers)
        yield conn


def response(conn):
    with conn.getresponse() as reply:
        payload = reply.read(4 * MIB + 1)
        require(len(payload) <= 4 * MIB, "oversized response")
        return reply.status, str(UUID(reply.getheader("X-Request-Id"))), json.loads(payload)


def request(port, token, path, data=None, key=None, *, status=200, method=None, owner=None):
    with opened(port, token, path, data, key, method=method, owner=owner) as conn:
        actual, ident, body = response(conn)
    require(actual == status, f"HTTP expected {status}, received {actual}")
    require(isinstance(body, dict), "invalid JSON response")
    if status >= 400:
        require(set(body) == {"code", "request_id", "retryable", "safe_message"}
                and body["request_id"] == ident, "unsafe error response")
    return ident, body
