"""D22 planned-slot accounting. A missing observation is never a fast sample."""

from collections import Counter
from dataclasses import dataclass
import hashlib
from http.client import HTTPException
import math
import time
from uuid import UUID

from tests.ha.local import opened, record, require, response

# Keep the ordinary group pristine. Only the second, noisy group owns the
# synthetic repository authorized by the site-side collector.
MAIN, HOT = "d22-main", "pd-routing"


@dataclass(frozen=True)
class Plan:
    sessions: int
    rate: int
    warmup: int
    seconds: int
    windows: int
    fanout: int
    burst: int

    @classmethod
    def for_case(cls, mixed, small):
        if small:
            return cls(6, 5, 1, 8, 2 if mixed else 1, 4 if mixed else 0, 4 if mixed else 0)
        return cls(100, 10, 60, 600, 12 if mixed else 1, 50 if mixed else 0, 60 if mixed else 0)

    @property
    def total(self):
        return self.seconds * self.windows


def now_us():
    return time.time_ns() // 1000


@dataclass(slots=True)
class Slot:
    number: int
    recipient: str | None  # None = hot-group broadcast, never an ordinary sample
    status: str = "unsent"
    lag_us: int = 0
    entry: int | None = None
    commit: int | None = None
    hint: int | None = None
    request_id: str | None = None
    message_id: str | None = None
    thread_id: str | None = None
    reconnect: int | None = None  # one accepted broadcast in each deliberate gap

    @property
    def group(self):
        return MAIN if self.recipient else HOT

    @property
    def key(self):
        return f"{self.group}-{self.number}"

    @property
    def digest(self):
        return hashlib.sha256(self.key.encode()).hexdigest()

    @property
    def target(self):
        return {"kind": "agent", "id": self.recipient} if self.recipient else {"kind": "group", "id": HOT}

    @property
    def body(self):
        return f"synthetic {self.group} slot {self.number}"

    def send(self, port, token, deadline, interval):
        data = {"type": "info", "target": self.target, "body": self.body}
        self.lag_us = round((time.monotonic() - deadline) * 1e6)
        if self.lag_us >= interval * 1e6:
            self.status = "missed_slot"  # no catch-up flood
            return
        try:
            self.entry = now_us()
            with opened(port, token, f"/ant/v1/groups/{self.group}/messages", data, self.key) as conn:
                code, self.request_id, result = response(conn)
        except (OSError, HTTPException):
            # The database is reconciled even when HTTP has no outcome.
            self.status = "transport"
            return
        self.status = str(code)
        if code == 201:
            require(result["status"] == "accepted", "invalid HTTP acceptance")
            self.message_id = str(UUID(result["message_id"]))
            self.thread_id = str(UUID(result["thread_id"]))


def rank(values, percentile):
    require(values, "empty latency window")
    return sorted(values)[(len(values) * percentile + 99) // 100 - 1]


def window(slots):
    commits, hints = [], []
    for slot in slots:
        commit = hint = math.inf
        if slot.status == "201" and slot.commit is not None:
            require(slot.entry is not None and slot.commit >= slot.entry, "negative commit latency")
            commit = slot.commit - slot.entry
            if slot.hint is not None:
                require(slot.hint >= slot.commit, "hint before PG commit timestamp")
                if slot.hint - slot.commit <= 10_000_000:
                    hint = slot.hint - slot.commit
        commits.append(commit)
        hints.append(hint)
    c95, c99 = rank(commits, 95), rank(commits, 99)
    h95, h99 = rank(hints, 95), rank(hints, 99)
    n, delivered = len(slots), sum(map(math.isfinite, hints))
    statuses = Counter(slot.status for slot in slots)

    def ms(value):
        return value / 1000 if math.isfinite(value) else "inf"

    return dict(
        planned=n, outcomes=dict(statuses), failed=n-statuses["201"],
        not_notified=sum(s.status == "201" and s.hint is None for s in slots),
        after_10s=sum(s.status == "201" and s.hint is not None and s.commit is not None
                      and s.hint - s.commit > 10_000_000 for s in slots),
        notified_10s=delivered, rate_10s=delivered/n, reject_rate=statuses["429"]/n,
        max_start_lag_ms=max(s.lag_us for s in slots)/1000,
        commit_p95_ms=ms(c95), commit_p99_ms=ms(c99), notify_p95_ms=ms(h95), notify_p99_ms=ms(h99),
        target_met=(c95 < 300_000 and c99 < 800_000 and h95 < 2_000_000 and h99 < 5_000_000
                    and 1000 * delivered >= 999 * n),
    )


def report(plan, ordinary, small, samples):
    first, size = plan.rate * plan.warmup, plan.rate * plan.seconds
    require(len(ordinary) == first + plan.windows * size, "incomplete send plan")
    record("warmup_excluded", planned=first, outcomes=dict(Counter(s.status for s in ordinary[:first])))
    passed = True
    for i in range(plan.windows):
        current = ordinary[first + i * size:first + (i + 1) * size]
        stats = window(current)
        if small:
            stats["target_met"] = None  # debug is not an SLO sample
        ok = stats["notified_10s"] == size if small else stats["target_met"]
        record("ordinary_window", window=i+1, reduced=small, passed=ok, **stats)
        passed &= ok
        if samples:
            for start in range(0, size, 100):
                record("samples_us", window=i+1, columns=["slot", "status", "entry", "commit", "hint"],
                       rows=[[s.number, s.status, s.entry, s.commit, s.hint] for s in current[start:start+100]])
    require(passed, "ordinary window failed (see per-window outcomes)")
