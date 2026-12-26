"""T24 hot group: real Git collector, independent site listener and mail pressure."""

import asyncio
from collections import Counter
import hashlib
import json
import subprocess
import time
from uuid import UUID, uuid4

from tests.ha.local import Failure, record, request, require, wait_for
from tests.isolation.git_methods import git_methods
from tests.load.measure import HOT, now_us
from tests.load.streams import parallel

IMPORT_PERIOD = 2


async def until(deadline):
    await asyncio.sleep(max(0, deadline - time.monotonic()))


class ImportSlot:
    """Keep the start deadline fixed. Report only durations, never a path, revision or response."""

    def __init__(self, number, due):
        self.number = number
        self.due = self.last = due
        self.stage_ms = {}

    @property
    def elapsed(self):
        return self.last - self.due

    def mark(self, stage, *, deadline_error=None):
        now = time.monotonic()
        self.stage_ms[stage] = round((now - self.last) * 1000, 3)
        self.last = now
        if deadline_error and self.elapsed >= IMPORT_PERIOD:
            record("git_slot_missed", **self.summary())
            raise Failure(deadline_error)

    def summary(self):
        return dict(slot=self.number, elapsed_ms=round(self.elapsed * 1000, 3), stage_ms=self.stage_ms)


class Imports:
    """Only generated Git trees. The dummy Owner approves independently checked metadata."""

    def __init__(self, lab, port, small):
        self.lab, self.port = lab, port
        self.group = f"/ant/v1/groups/{HOT}"
        self.source = "/sources/git-methods"
        self.readers = ["route-a", "cache-b"]
        self.size = 256 if small else 16384
        self.count = self.batches = self.bytes = 0
        self.repo, _ = lab.stack.enter_context(git_methods())
        self.proc, self.site_port = lab.ingest()
        self.issue()
        self.control("/sources", {"source_id": "git-methods", "readers": self.readers})

    def issue(self):
        # Dedicated aliases: rotating the mail subscribers must not rotate
        # a site token or an in-flight approval.
        self.lab.tokens.pop("owner-a", None)
        self.owner = self.lab.tokens[self.lab.owner("a")]
        self.site = self.lab.site("git-methods", HOT)
        self.lab.session("import-owner", "route-a", group=HOT)
        self.lab.session("import-reader", "cache-b", group=HOT)
        self.rotate = time.monotonic() + 2700

    def control(self, path, data=None):
        _, result = request(self.port, self.lab.tokens["import-owner"], self.group + path,
                            data, str(uuid4()) if data is not None else None, owner=self.owner)
        return result

    def collect(self, action):
        result = subprocess.run(
            [self.lab.bins / "ant-collector", action, "--source", "git-methods", "--root", self.repo],
            env={**self.lab.env, "ANTCOLONY_SITE_TOKEN": self.site,
                 "ANTCOLONY_INGEST_URL": f"http://127.0.0.1:{self.site_port}"},
            stdin=subprocess.DEVNULL, capture_output=True, timeout=10)
        require(result.returncode == 0, f"collector {action} failed")
        return json.loads(result.stdout)

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "core.hooksPath=/dev/null", "-c", "user.name=Synthetic Owner",
             "-c", "user.email=fixture@example.invalid", *args],
            cwd=self.repo, env={**self.lab.env, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": "/dev/null"},
            timeout=5, stderr=subprocess.DEVNULL, text=True).strip()

    def submit(self, slot):
        slot.mark("dispatch", deadline_error="Git import lane fell behind")
        if time.monotonic() >= self.rotate:
            self.issue()
            slot.mark("refresh")
        contents = f"Rule: synthetic window {self.count}\n".ljust(self.size, ".")
        paths = {"method": "armory/pd/alignment.md", "negative": "armory/pd/negative.md",
                 "skill": "skills/window/SKILL.md"}
        (self.repo / paths["method"]).write_text(contents, encoding="ascii")
        self.git("add", "--", paths["method"])
        self.git("commit", "--no-gpg-sign", "-qm", "synthetic update")
        revision = self.git("rev-parse", "HEAD")
        slot.mark("git")
        preview = str(UUID(self.control(self.source + "/sync", {})["preview_id"]))
        slot.mark("sync")
        metadata = self.collect("preview")
        require(metadata["preview_id"] == preview, "wrong collector preview")
        slot.mark("preview")
        manifest = self.control(f"{self.source}/previews/{preview}")
        selected = manifest["selected"]
        require(manifest["state"] == "ready" and manifest["source_revision"] == revision
                and sorted(manifest["readers"]) == sorted(self.readers)
                and manifest["manifest_digest"] == metadata["manifest_digest"]
                and [e["asset_id"] for e in selected] == sorted(paths), "wrong publication scope")
        for entry in selected:
            path = paths[entry["asset_id"]]
            data = (self.repo / path).read_bytes()
            require(entry["locator"] == path and entry["size_bytes"] == len(data)
                    and entry["digest"] == hashlib.sha256(data).hexdigest(), "wrong Git metadata")
        slot.mark("verify")
        approved = self.control(self.source + "/approvals", {
            "readers": self.readers, "preview_id": preview, "ttl_seconds": 1200,
            "manifest_digest": manifest["manifest_digest"]})
        run = str(UUID(approved["run_id"]))
        slot.mark("approve")
        upload = self.collect("upload")
        require(upload["run_id"] == run and upload["state"] == "staged"
                and upload["uploaded"] == len(selected), "incomplete collector upload")
        slot.mark("upload")
        wait_for(lambda: self.control(f"{self.source}/runs/{run}")["state"] == "published",
                 "unpublished Git import", seconds=5)
        slot.mark("publish")
        _, view = request(self.port, self.lab.tokens["import-reader"],
                          f"{self.group}/assets/method/versions/{revision}?source_id=git-methods")
        require(view["body"] == contents and view["version"] == revision, "wrong online revision")
        slot.mark("readback")
        self.count += 1
        self.bytes += sum(item["size_bytes"] for item in selected)
        self.batches += len(selected)

    async def pressure(self, start, plan):
        # Never queue a burst of late imports. Require progress throughout.
        counts = Counter()
        slowest = None
        for offset in range(0, plan.total, IMPORT_PERIOD):
            slot = ImportSlot(offset // IMPORT_PERIOD + 1, start + offset)
            await until(slot.due)
            await asyncio.to_thread(self.submit, slot)
            slot.mark("return", deadline_error="Git publication missed its slot")
            if slowest is None or slot.elapsed > slowest.elapsed:
                slowest = slot
            counts[offset // plan.seconds + 1] += 1
        require(slowest is not None, "empty import schedule")
        record("git_imports", runs=self.count, per_window=dict(counts), concurrency=1,
               period_s=IMPORT_PERIOD, slowest=slowest.summary(),
               batches=self.batches, bytes=self.bytes, real_collector=True, synthetic_only=True)
        require(len(counts) == plan.windows and all(n == plan.seconds // IMPORT_PERIOD for n in counts.values()),
                "incomplete background work in a measured window")

    def verify(self):
        result = self.lab.sql(f"""SELECT
            (SELECT count(*) FROM job_runs WHERE purpose='ingest' AND state='published'),
            (SELECT count(*) FROM job_batches WHERE received_epoch IS NOT NULL),
            (SELECT count(*) FROM job_results),
            (SELECT count(*) FROM job_attempts WHERE outcome IS NULL),
            (SELECT count(*) FROM published_versions WHERE group_id='{HOT}' AND source_id='git-methods'),
            (SELECT count(*) FROM audit_events WHERE operation <> 'send_message'),
            (SELECT count(*) FROM action_receipts r JOIN audit_events a USING(request_id,operation)
              WHERE r.group_id='{HOT}' AND r.operation IN ('register_source','sync_source','approve_source')
                AND r.result IS NOT NULL)""")
        controls = 1 + 2*self.count
        require(result == f"{self.count}|{self.batches}|{self.count}|0|{self.count}|{controls}|{controls}",
                "unreconciled background work")


def quota(lab, enable):
    # The first hot recipient receives normally but has no outbound capacity.
    # Events have their own admission lane. Restore normal GETs before re-read.
    scope = f"workspace_id='lab' AND group_id='{HOT}' AND agent_id='hot-0' AND membership_epoch=1"
    if enable:
        lab.sql(f"""INSERT INTO request_agent_limits
            (workspace_id,group_id,agent_id,membership_epoch,lane,rpm,burst,max_active)
            SELECT workspace_id,group_id,agent_id,membership_epoch,'mail',60,1,0
              FROM current_bindings WHERE {scope}""")
        record("hot_probe_budget", lane="mail", rpm=60, burst=1, max_active=0)
    else:
        lab.sql(f"DELETE FROM request_agent_limits WHERE {scope} AND lane='mail'")


def denied(lab, ports, number):
    for i, port in enumerate(ports):
        request(port, lab.tokens["hot-0"], f"/ant/v1/groups/{HOT}/messages",
                {"type": "info", "target": {"kind": "agent", "id": "route-a"}, "body": "synthetic"},
                f"denied-{number}-{i}", status=429)


async def drain(lab, stopped, *, cutoff=None):
    query = "SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL"
    if cutoff is not None:
        # Ordinary sends continue: only require the whole prefix through the
        # end of the burst (plus ALL hot-group events) to drain.
        query += f" AND (group_id='{HOT}' OR created_at<=to_timestamp({cutoff}/1000000.0))"
    initial = None
    while True:
        pending = int(await asyncio.to_thread(lab.sql, query))
        if initial is None:
            initial = pending
        elapsed = time.monotonic() - stopped
        require(elapsed <= 60, "outbox did not drain in 60 seconds")
        if pending == 0:
            return initial, round(elapsed, 3)
        await asyncio.sleep(0.2)


async def burst(run, tasks, number, start):
    plan, streams, slow = run.plan, run.hot_streams, run.slow
    stop = start + plan.burst
    await until(start - 0.7)
    gate = asyncio.Event()
    await slow.open(tasks, run.ports[0], run.lab.tokens[slow.alias], gate)
    paused = time.monotonic()
    require(paused <= start, "slow reader missed burst start")
    offset = number * plan.burst
    slots = run.hot[offset:offset + plan.burst]
    async with asyncio.TaskGroup() as sends:
        sends.create_task(run.schedule(slots, start, 1))
        # Disconnect ALL hot devices around a scheduled group send, then resume
        # concurrently via Last-Event-ID on the other process.
        gap = slots[plan.burst // 2]
        middle = start + plan.burst // 2
        await until(middle - 0.4)
        require(all(s.last for s in streams), "hot devices missing pre-storm cursor")
        await parallel(s.close() for s in streams)
        offline = now_us()
        while gap.status == "unsent" and time.monotonic() < middle + 1.5:
            await asyncio.sleep(0.02)
        require(gap.status == "201" and gap.entry >= offline, "no accepted send during disconnect")
        reconnect = time.monotonic()
        gap.reconnect = now_us()
        await run.connect(tasks, streams, move=True, batch=len(streams))
        online = time.monotonic() - reconnect
    await until(stop)
    gate.set()
    paused = time.monotonic() - paused
    initial, drained = await drain(run.lab, stop, cutoff=now_us())
    outcomes = Counter(s.status for s in slots)
    require(outcomes["201"] > 0 and set(outcomes) <= {"201", "429"}, "invalid burst outcomes")
    through = sum(s.status == "201" for s in run.hot[:offset + plan.burst])
    while any(len(s.history) < through for s in [*streams, slow]):
        require(time.monotonic() - stop < 60, "hot streams did not catch up")
        await asyncio.sleep(0.05)
    require(all(len(s.history) == s.highest == through for s in [*streams, slow]),
            "hot cursor gap or extra hint")
    await slow.close()
    await asyncio.to_thread(denied, run.lab, run.ports, number)
    record("hot_window", window=number+1, outcomes=dict(outcomes), fanout=plan.fanout,
           reject_rate=outcomes["429"]/len(slots), quota_probes_429=len(run.ports),
           reconnected=len(streams), reconnect_s=round(online, 3), paused_reader_s=round(paused, 3),
           backlog_at_stop=initial, drained_s=drained)
