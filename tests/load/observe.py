"""Measure at the shared kernel clock and the application/PG boundaries."""

import asyncio
import json
import os
from pathlib import Path
import re
import shutil
import time

from tests.ha.local import MIB, record, require
from tests.load.measure import now_us


def process_stats(pid):
    # Only handles launched by this driver. HWM is the kernel's per-process
    # high-water mark, not a sum of peaks sampled at different times.
    root = Path("/proc") / str(pid)
    fields = (root / "stat").read_text().rsplit(")", 1)[1].split()
    cpu = (int(fields[11]) + int(fields[12])) / os.sysconf("SC_CLK_TCK")
    hwm = re.search(r"VmHWM:\s+(\d+) kB", (root / "status").read_text())
    require(hwm, "process memory counters unavailable")
    return {"cpu_s": round(cpu, 3), "peak_rss_kib": int(hwm[1])}


class Observer:
    def __init__(self, lab, processes):
        self.lab, self.processes = lab, processes
        self.peaks = {}
        self.clock = None
        self.samples = 0
        self.anchor = now_us() - time.monotonic_ns() // 1000
        limits = lab.sql("""SELECT row_to_json(l) FROM request_limits l
            WHERE lane='mail' AND workspace_id IS NULL""")
        record("budget", mail_default=json.loads(limits), pg_max_connections=int(lab.sql("SHOW max_connections")),
               clock="shared_host_realtime_us", entry="client_before_request",
               commit="pg_xact_commit_timestamp(messages.xmin)", hint="first_valid_sse")

    def sample(self):
        require(all(p.poll() is None for p in self.processes.values()), "application process exited")
        require(shutil.disk_usage(self.lab.root).free >= 128 * MIB, "temporary space guard")
        before = now_us()
        row = self.lab.sql("""
            SELECT (extract(epoch FROM clock_timestamp())*1000000)::bigint,
                   (SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend'),
                   (SELECT count(*) FROM pg_stat_activity WHERE usename='ant_proxy'),
                   (SELECT count(*) FROM pg_stat_activity WHERE wait_event_type='Lock'),
                   count(*),coalesce(max(extract(epoch FROM clock_timestamp()-created_at)*1000),0)::bigint
              FROM event_outbox WHERE hinted_at IS NULL
        """)
        after = now_us()
        pg, *samples = map(int, row.split("|"))
        require(before <= pg <= after, "host/PG clock discontinuity")
        # The PG clock reading occurred somewhere inside the psql round trip.
        # Report its tightest bracket, not a claim of sub-ms synchronization.
        if self.clock is None or after - before < self.clock["rtt_us"]:
            self.clock = dict(rtt_us=after-before, offset_min_us=pg-after, offset_max_us=pg-before)
        samples.append(abs(after - time.monotonic_ns() // 1000 - self.anchor))
        labels = ("connections", "proxy_connections", "pg_lock_waiters", "backlog", "oldest_ms", "drift_us")
        for name, value in zip(labels, samples, strict=True):
            self.peaks[name] = max(self.peaks.get(name, 0), value)
        self.samples += 1

    async def monitor(self, end, period):
        while time.monotonic() < end:
            await asyncio.to_thread(self.sample)
            await asyncio.sleep(min(period, max(0, end - time.monotonic())))

    def report(self, mixed):
        self.sample()
        stats = {name: process_stats(p.pid) for name, p in self.processes.items()}
        stats["driver"] = process_stats(os.getpid())
        # D33 records aggregate SQLx acquisition and queue maxima on pressure
        # transitions. No alert is NOT a zero wait. Never echo the raw log.
        observed = []
        with (self.lab.root / "service.log").open("rb") as log:
            for line in log:
                match = re.search(rb"ant_limit lane=mail .*max_queue_ms=(\d+) max_pool_ms=(\d+)", line)
                if match:
                    observed.append(tuple(map(int, match.groups())))
        record("resources", processes=stats, samples=self.samples, sampled_peaks=self.peaks,
               clock=self.clock, pressure_records=len(observed),
               max_reported_queue_ms=max((q for q, _ in observed), default=None),
               max_reported_admission_pool_ms=max((p for _, p in observed), default=None))
        if mixed:
            require(observed, "no D33 pressure telemetry from quota probes")
