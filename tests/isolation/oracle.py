"""Synthetic D06 checks; no service connections. Both YAML files use JSON syntax.

Use one Run per isolated test. Send run.sample("private_message") as the body,
then run.check("cache-b", "body", response, require="private_message"). Pass
complete, run-scoped DB rows to assert_deliveries, not a recipient-filtered view.
"""

import json
import secrets
from collections import Counter
from collections.abc import Mapping
from contextlib import contextmanager
from datetime import datetime, timedelta, timezone
from hashlib import sha256
from pathlib import Path
from uuid import uuid4


FIXTURES = Path(__file__).resolve().parents[1] / "fixtures"
SCENARIO = json.loads((FIXTURES / "scenario.yaml").read_text(encoding="utf-8"))
EXPECTED = json.loads((FIXTURES / "expected.json").read_text(encoding="utf-8"))


def _utc(value):
    if isinstance(value, str):
        value = datetime.fromisoformat(value.replace("Z", "+00:00"))
    if value.utcoffset() is None:
        raise ValueError("Test time must include a UTC offset")
    return value.astimezone(timezone.utc)


def _decode(value):
    if isinstance(value, (bytes, bytearray, memoryview)):
        return bytes(value).decode("utf-8", errors="replace")
    raise TypeError("Pass JSON, text or bytes, not a response object")


class Run:
    def __init__(self, now=None):
        self.run_id = "synthetic-" + uuid4().hex
        self.now = _utc(SCENARIO["clock"] if now is None else now)
        self._markers = {kind: secrets.token_hex(16) for kind in SCENARIO["samples"]}

    def advance(self, seconds):
        self.now += timedelta(seconds=seconds)

    def marker(self, kind):
        return self._markers[kind]

    def sample(self, kind):
        return SCENARIO["samples"][kind] + " " + self.marker(kind)

    def _allowed(self, kind, agent, channel, group, task, epoch):
        rule = EXPECTED["allow"][kind]
        return (
            group == rule["group"] and agent in rule["agents"] and epoch == rule["epoch"]
            and ("task" not in rule or task == rule["task"])
            and channel == rule["channel"]
            and ("expires_at" not in rule or self.now < _utc(rule["expires_at"]))
        )

    def check(self, agent, channel, payload, *, group="pd-routing", task="t-42", epoch=1, require=None):
        """Scan one output boundary, including JSON keys. Never echo observations."""
        text = json.dumps(payload, default=_decode, ensure_ascii=False).lower()
        for kind, marker in self._markers.items():
            if marker in text and not self._allowed(kind, agent, channel, group, task, epoch):
                raise AssertionError(f"Forbidden marker: {kind}")
        if require is not None and self.marker(require) not in text:
            raise AssertionError("Required marker missing")

    def check_count(self, agent, channel, kind, count, *, group="pd-routing", task="t-42", epoch=1):
        """Check a query scoped to one marked record, even when no text is returned."""
        visible = self._allowed(kind, agent, channel, group, task, epoch)
        if type(count) is not int or count != int(visible):
            raise AssertionError("Unexpected visible count")


class RestrictedBackend:
    """Fixture-only exact-version lookup. Empty grants never reach the data reader."""

    def __init__(self, run):
        self.run = run
        self.revoked = set()
        self.reads = 0

    def read(self, agent, ref, *, group="pd-routing", task="t-42", epoch=1):
        scope = SCENARIO["task"]
        asset = SCENARIO["assets"].get(ref)
        grant = SCENARIO["synthetic_grants"]["svc-results"]
        if (
            not asset or ref not in ("ctx-a7@3", grant["snapshot"])
            or group != scope["group"] or task != scope["id"]
            or agent not in asset["audience"] or (agent, ref) in self.revoked
            or SCENARIO["membership_epochs"][group].get(agent) != epoch
            or self.run.now >= _utc(asset["expires_at"])
        ):
            return None

        self.reads += 1
        if ref == "ctx-a7@3":
            return self.run.sample("targeted_card")
        reports = []
        for name in ("full/summary.json", "steady/summary.json"):
            data = (FIXTURES / "svc-results" / name).read_bytes()
            if sha256(data).hexdigest() != grant["sha256"][name]:
                raise ValueError("Unapproved synthetic report revision")
            reports.append(json.loads(data))
        return reports


class DeliveryMismatch(AssertionError):
    """Inspect differences in memory. Only counts go into test output."""

    def __init__(self, expected, seen):
        self.missing = expected.keys() - seen.keys()
        self.extra = seen.keys() - expected.keys()
        self.duplicates = {key: n - 1 for key, n in seen.items() if n > 1}
        super().__init__(
            f"Delivery mismatch: missing={len(self.missing)}, extra={len(self.extra)}, "
            f"duplicate={sum(self.duplicates.values())}"
        )


def _delivery(row):
    if isinstance(row, Mapping):
        return row["message_id"], row["recipient_agent_id"], row["membership_epoch"]
    if isinstance(row, (str, bytes)) or len(row) != 3:
        raise ValueError("Expected a delivery triple")
    return tuple(row)


def assert_deliveries(expected, actual):
    """Compare frozen (message_id, recipient_agent_id, membership_epoch) triples."""
    wanted = Counter(map(_delivery, expected))
    if any(n != 1 for n in wanted.values()):
        raise ValueError("Duplicate in expected recipient snapshot")
    seen = Counter(map(_delivery, actual))
    if wanted != seen:
        raise DeliveryMismatch(wanted, seen)


def assert_transaction(actual, *, committed):
    """Check per-operation row counts for the single-recipient send, including retries."""
    if type(committed) is not bool:
        raise ValueError("Resolve unknown outcomes before reconciliation")
    target = EXPECTED["transaction"]["committed" if committed else "rolled_back"]
    for table, count in target.items():
        if type(actual.get(table)) is not int or actual[table] != count:
            raise AssertionError(f"Incorrect row count: {table}")
    if actual.keys() != target.keys():
        raise AssertionError("Unexpected transaction table")


@contextmanager
def interruptible(transaction, at=None):
    """Wrap a commit-on-success context; raise inside it or after commit before reply."""
    if at not in (None, "before_commit", "after_commit"):
        raise ValueError("Unknown interruption point")
    with transaction as tx:
        yield tx
        if at == "before_commit":
            raise ConnectionAbortedError(at)
    if at == "after_commit":
        raise ConnectionAbortedError(at)
