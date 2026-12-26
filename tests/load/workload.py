"""D22: isolated T04 latency or T24 mixed load; never benchmark an existing service."""

import asyncio
from dataclasses import asdict
from pathlib import Path
import sys
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tests.ha.local import arguments, disposable, execute, record, require
from tests.ha.pg16 import track_commits
from tests.load import mixed
from tests.load.measure import HOT, MAIN, Plan, Slot, report
from tests.load.observe import Observer
from tests.load.reconcile import reconcile
from tests.load.streams import Stream, parallel


def group(lab, name, prefix, count):
    # The only mailboxes in the test groups are the frozen synthetic audience
    # and one sender. Nobody is added or removed during the timed segment.
    seeded = ["cache-b", "review-c"] if name == HOT else []
    generated = count - len(seeded)
    require(generated > 0, "no synthetic probe recipient")
    agents = [f"{prefix}-{i}" for i in range(generated)] + seeded
    provision = "" if seeded else f"""
        INSERT INTO collaboration_groups(workspace_id,group_id) VALUES ('lab','{name}');
        INSERT INTO group_members(workspace_id,group_id,owner_id,owner_epoch,role)
            VALUES ('lab','{name}','user-a',1,'owner'),('lab','{name}','user-b',1,'member');
        INSERT INTO group_agents(workspace_id,group_id,agent_id,membership_epoch,owner_id)
            VALUES ('lab','{name}','route-a',1,'user-a');
    """
    lab.sql(f"""
        BEGIN;
        {provision}
        INSERT INTO agents(workspace_id,agent_id,owner_id)
            SELECT 'lab','{prefix}-'||i,'user-b' FROM generate_series(0,{generated-1}) i;
        INSERT INTO group_agents(workspace_id,group_id,agent_id,membership_epoch,owner_id)
            SELECT 'lab','{name}',agent_id,1,owner_id FROM agents WHERE workspace_id='lab'
             AND agent_id LIKE '{prefix}-%';
        COMMIT;
    """)
    actual = lab.sql(f"""SELECT agent_id FROM current_bindings WHERE workspace_id='lab'
        AND group_id='{name}' AND membership_epoch=1""").splitlines()
    require(sorted(actual) == sorted([*agents, "route-a"]), "unexpected initial audience")
    return agents


class Run:
    def __init__(self, lab, plan, small):
        self.lab, self.plan, self.small = lab, plan, small
        main = group(lab, MAIN, "ordinary", plan.sessions)
        self.audiences = {MAIN: main}
        self.regular = [Stream(agent, agent) for agent in main]
        self.hot_streams = []
        self.slow = None
        self.jobs = None
        if plan.fanout:
            hot = group(lab, HOT, "hot", plan.fanout)
            self.audiences[HOT] = hot
            self.hot_streams = [Stream(a, a + suffix) for a in hot for suffix in ("", "-second")]
            self.slow = Stream(hot[0], "paused")
            mixed.quota(lab, True)
        self.live = self.regular + self.hot_streams
        self.all_streams = self.live + ([self.slow] if self.slow else [])
        self.subscribers = {}
        for stream in self.all_streams:
            self.subscribers.setdefault(stream.agent, []).append(stream)
        self.issue()
        self.ordinary = [Slot(i, main[i % len(main)]) for i in range((plan.warmup + plan.total)*plan.rate)]
        self.hot = [Slot(i, None) for i in range(plan.windows*plan.burst)]
        servers = [lab.proxy() for _ in range(2 if plan.fanout else 1)]
        self.ports = [port for _, port in servers]
        processes = {f"proxy{i}": p for i, (p, _) in enumerate(servers)}
        processes["worker"] = lab.worker()
        if plan.fanout:
            self.jobs = mixed.Imports(lab, self.ports[0], small)
            processes["ingest"] = self.jobs.proc
        self.observer = Observer(lab, processes)

    def issue(self):
        identities = [(f"sender-{g}", "route-a", g) for g in self.audiences]
        identities.extend((s.alias, s.agent, MAIN if s.agent.startswith("ordinary-") else HOT)
                          for s in self.all_streams)
        # Mint fresh one-hour fixture sessions, never extend the lifetime of
        # the old bearer. Switch the local aliases only after the SQL commit.
        batch = [self.lab.session_sql("new-" + alias, agent, group=g) for alias, agent, g in identities]
        self.lab.sql("\n".join(["BEGIN;", *batch, "COMMIT;"]))
        self.lab.tokens.update({a: self.lab.tokens.pop("new-" + a) for a, _, _ in identities})

    async def connect(self, tasks, streams, *, move=False, batch=8):
        def target(stream, index):
            if not move:
                return self.ports[index % len(self.ports)]
            # A session rotation may have reset the previous window's split.
            require(len(self.ports) == 2 and stream.port in self.ports, "invalid reconnect origin")
            return next(port for port in self.ports if port != stream.port)

        for start in range(0, len(streams), batch):
            await parallel(
                stream.open(tasks, target(stream, i), self.lab.tokens[stream.alias])
                for i, stream in enumerate(streams[start:start+batch], start)
            )

    async def schedule(self, slots, start, rate):
        # Absolute monotonic deadlines. At most eight normal or two hot sends
        # can be in flight. A full client queue costs a planned slot.
        active = set()
        async with asyncio.TaskGroup() as sends:
            for i, slot in enumerate(slots):
                deadline = start + i / rate
                await mixed.until(deadline)
                if len(active) >= (8 if slot.recipient else 2):
                    slot.status = "client_queue_full"
                    continue
                port = self.ports[(slot.number + 1) % len(self.ports)]
                token = self.lab.tokens["sender-" + slot.group]
                task = sends.create_task(asyncio.to_thread(slot.send, port, token, deadline, 1/rate))
                active.add(task)
                task.add_done_callback(active.discard)

    async def stress(self, tasks, start):
        for number in range(self.plan.windows):
            window = start + self.plan.seconds * number
            await mixed.burst(self, tasks, number, window)
            # Refresh in quiet intervals, never during the reconnect exercise.
            # The short profile also covers make-before-break rotation.
            if number in ((0,) if self.small else (4, 8)):
                await mixed.until(window + (5 if self.small else 300))
                await asyncio.to_thread(self.issue)
                await self.connect(tasks, self.live)
                record("sessions_rotated", after_window_burst=number+1)

    async def timed(self):
        plan = self.plan
        async with asyncio.TaskGroup() as readers:
            try:
                await self.connect(readers, self.live)
                record("online", ordinary=len(self.regular), hot=len(self.hot_streams),
                       proxies=len(self.ports))
                warmup = time.monotonic() + 0.3
                start = warmup + plan.warmup
                end = start + plan.total
                async with asyncio.TaskGroup() as lanes:
                    lanes.create_task(self.schedule(self.ordinary, warmup, plan.rate))
                    lanes.create_task(self.observer.monitor(end, 1 if self.small else 5))
                    if self.jobs:
                        lanes.create_task(self.jobs.pressure(start, plan))
                        lanes.create_task(self.stress(readers, start))
                tail = time.monotonic() + 10.1
                initial, seconds = await mixed.drain(self.lab, end)
                record("final_drain", initial=initial, seconds=seconds)
                # Missing hints must have the full opportunity to arrive even
                # after the last scheduled send. Do not close on worker mark.
                while sum(len(s.history) for s in self.regular) < len(self.ordinary):
                    if time.monotonic() >= tail:
                        break
                    await asyncio.sleep(0.05)
            finally:
                await parallel(s.close() for s in self.all_streams)

    def verify(self, samples):
        self.observer.report(bool(self.jobs))
        if self.jobs:
            self.jobs.verify()
            mixed.quota(self.lab, False)
        reconcile(self.lab, self.ports, self.ordinary + self.hot, self.audiences, self.subscribers)
        report(self.plan, self.ordinary, self.small, samples)


def run(args, bins):
    plan = Plan.for_case(args.case == "t24", args.small)
    record("plan", **asdict(plan), mixed_import="git-collector" if plan.fanout else None)
    free_mib = 192 if args.small else (2048 if plan.fanout else 512)
    with disposable(bins, free_mib) as lab:
        track_commits(lab)
        trial = Run(lab, plan, args.small)
        asyncio.run(trial.timed())
        trial.verify(args.samples)


if __name__ == "__main__":
    options = arguments(__doc__, ("t04", "t24"))
    execute(options, 240 if options.small else (9000 if options.case == "t24" else 1200), run)
