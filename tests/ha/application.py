"""D23: full application failover or physical backup recovery on disposable PG16."""

from contextlib import ExitStack, contextmanager
from http.client import RemoteDisconnected
from pathlib import Path
import select
import subprocess
import sys
import time
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[2]))
from tests.ha import failover, pg16
from tests.ha.business import CLAIM, GROUP, PENDING, VERSION, Client, Write, letter, snapshot
from tests.ha.local import Failure, arguments, disposable, execute, opened, record, require, wait_for
from tests.lab import sandbox

TOOLS = ("pg_basebackup", "pg_verifybackup", "pg_waldump")
QUICK = "combined_small"


def drained(lab, worker):
    def ready():
        require(worker.poll() is None, "worker exited")
        return lab.sql(PENDING) == "0"

    wait_for(ready, "notification backlog did not clear", 60)


def recover(lab, client, previous, *, has_lost, has_before, replica=None):
    # No app traffic or repair writes before comparing the original records.
    require(snapshot(lab) == previous, "business snapshot changed before retries")
    proxy, client.port = lab.proxy()
    if has_lost:
        client.resolve_unknown("lost", committed=True)
    if has_before:
        before = client.resolve_unknown("blocked", committed=False)
    client.reconcile(previous)
    client.replay()
    require(snapshot(lab) == previous, "retry mutated an acknowledged transaction")
    if has_before:
        client.commit(before)  # confirmed absent in this closed fixture only
    worker = lab.worker()
    client.commit(letter("probe"))
    client.catch_up(lab)
    drained(lab, worker)
    client.inbox()
    final = snapshot(lab)
    client.reconcile(final)
    if replica is not None:
        require(pg16.synchronous(lab, "c") and final == snapshot(replica),
                "new synchronous copy differs after HTTP probe")
    return proxy, worker


@contextmanager
def before_commit(lab, client):
    # A SHARE lock blocks the real send's final INSERT into event_outbox,
    # after business rows, audit and receipt, before the handler can commit.
    process = subprocess.Popen(
        ["psql", "-XqAt", *pg16.connection(lab), "-d", sandbox.DB, "-v", "ON_ERROR_STOP=1",
         "-c", "BEGIN; LOCK TABLE event_outbox IN SHARE MODE", "-f", "-"],
        env={**lab.env, "PGAPPNAME": "d23_block"}, cwd=lab.root,
        stdin=subprocess.PIPE, stdout=lab.log, stderr=lab.log,
    )
    try:
        wait_for(lambda: lab.sql("""SELECT count(*) FROM pg_stat_activity
            WHERE application_name='d23_block' AND state='idle in transaction'""") == "1",
                 "could not arm pre-commit barrier")
        with client.in_flight(letter("blocked")) as conn:
            wait_for(lambda: lab.sql("""
                SELECT count(*) FROM pg_stat_activity w JOIN pg_stat_activity b
                  ON b.pid=ANY(pg_blocking_pids(w.pid))
                 WHERE b.application_name='d23_block' AND w.usename='ant_proxy'
                   AND w.wait_event_type='Lock' AND w.backend_xid IS NOT NULL
                   AND w.query ILIKE '%INSERT INTO event_outbox%'
            """) == "1", "real application never blocked before commit", seconds=1.8)
            yield
            try:
                with conn.getresponse() as reply:
                    require(reply.status == 503, "unexpected reply to interrupted send")
            except (RemoteDisconnected, ConnectionResetError):
                pass
            record("unknown", boundary="pre_commit_no_success")
    finally:
        process.stdin.close()
        sandbox.stop_process(process)


def insufficient_sync(b, c, client, proxy, worker):
    sandbox.stop_process(worker)
    pg16.stop(c)
    wait_for(lambda: b.sql("SELECT count(*) FROM pg_stat_replication") == "0",
             "synchronous replica still attached")
    require(not pg16.synchronous(b, "c"), "sync gate unexpectedly open")
    waiting = """SELECT EXISTS (SELECT FROM pg_stat_activity
        WHERE usename='ant_proxy' AND wait_event='SyncRep')"""
    cmd = letter("no-sync")
    status = None
    with client.in_flight(cmd) as conn:
        wait_for(lambda: b.sql(waiting) == "t", "HTTP write never reached SyncRep", seconds=3)
        if select.select([conn.sock], [], [], 1)[0]:
            # D33 can fail closed on its own 750 ms admission deadline.
            try:
                with conn.getresponse() as reply:
                    status = reply.status
                    require(status == 503, "write acknowledged without synchronous standby")
            except (RemoteDisconnected, ConnectionResetError):
                pass
        else:
            require(b.sql(waiting) == "t", "lost SyncRep barrier")
    # Admission may itself need a WAL commit. A disconnected request can
    # therefore be absent OR committed. Quiesce the old proxy before lookup.
    pg16.start(c)
    wait_for(lambda: pg16.synchronous(b, "c"), "no synchronous copy after restart")
    sandbox.stop_process(proxy)
    _, client.port = b.proxy()
    result = client.resolve(cmd)
    require(result["status"] in ("committed", "unknown"), "unrecognized uncertain result")
    committed = result["status"] == "committed"
    client.resolve_unknown(cmd.key, committed)
    client.reconcile(snapshot(b))
    if not committed:
        client.commit(cmd)
    client.replay()
    drained(b, b.worker())
    client.catch_up(b)
    client.reconcile(snapshot(b))
    require(snapshot(b) == snapshot(c), "standby divergence after uncertain write")
    record("no_sync", observation_limit_s=1, http_status=status, later_committed=committed)


def switch(a, phase):
    record("case", phase=phase)
    b, c = pg16.replicate(a)
    proxy, port = a.proxy()
    client = Client(a, port)
    worker = a.worker()
    client.seed(a)
    client.advance()
    client.revoke()
    drained(a, worker)
    sandbox.stop_process(worker)
    has_lost = phase in (failover.AFTER, QUICK)
    has_before = phase in (failover.BEFORE, QUICK)
    if has_lost:
        client.drop_reply(a, letter("lost"))
    if phase in (failover.ACCEPTED, QUICK):
        client.commit(letter("accepted"))
    require(pg16.synchronous(a, "b"), "synchronous copy missing before injection")
    previous = snapshot(a)
    watermark = failover.Watermark.capture(a)
    with ExitStack() as barrier:
        if has_before:
            barrier.enter_context(before_commit(a, client))
        started = time.monotonic()
        pg16.stop(a, immediate=True)
        watermark.fenced()
    sandbox.stop_process(proxy)
    pg16.promote(b, watermark, previous)
    proxy, worker = recover(b, client, previous, has_lost=has_lost, has_before=has_before, replica=c)
    elapsed = time.monotonic() - started
    record("read_write_reconciled", phase=phase, local_seconds=round(elapsed, 3), lost_confirmed=0)
    require(elapsed <= 300, "local recovery exceeded 300 seconds")
    if phase in (failover.ACCEPTED, QUICK):
        insufficient_sync(b, c, client, proxy, worker)


def read_only(lab):
    before = snapshot(lab)
    lab.sql("ALTER ROLE ant_proxy SET default_transaction_read_only=on")
    try:
        proxy, port = lab.proxy()  # new connection pool inherits read-only
        client = Client(lab, port)
        client.call(letter("read-only"), status=503)
        client.call(Write("read-only-claim", CLAIM, VERSION), status=503)
        sandbox.stop_process(proxy)
    finally:
        lab.sql("ALTER ROLE ant_proxy RESET default_transaction_read_only")
    require(snapshot(lab) == before, "read-only database accepted a mutation")
    record("readonly", send=503, claim=503)


def degraded(lab, client):
    # Disable the real local publisher, not the mail worker. A 202 is not a
    # publication. Assignment and ordinary mail must still work.
    publisher, port = lab.ingest(ANTCOLONY_INDEX_OFF="1")
    client.stage(lab, port)
    client.check_reference(visible=False)
    client.advance()
    client.inbox()
    require(lab.sql("SELECT state FROM job_runs WHERE purpose='ingest'") == "staged",
            "disabled index published staged data")
    sandbox.stop_process(publisher)
    publisher, _ = lab.ingest()
    wait_for(lambda: lab.sql("SELECT state FROM job_runs WHERE purpose='ingest'") == "published",
             "index restart did not activate staged version")
    client.check_reference()
    client.check_reference(actor="review-c")
    source = " WHERE workspace_id='lab' AND group_id='pd-routing' AND source_id='git-methods'"
    # A later upstream regrant must not resurrect the old import. Isolate
    # this denial from the membership removal exercised afterwards.
    lab.sql("UPDATE source_catalog SET granted_agents=ARRAY['route-a','cache-b']" + source)
    client.check_reference(visible=False, actor="review-c")
    lab.sql("UPDATE source_catalog SET granted_agents=ARRAY['route-a','cache-b','review-c']" + source)
    client.check_reference(visible=False, actor="review-c")
    sandbox.stop_process(publisher)
    record("index_recovered", previously_staged=True, reference_verified=True)
    # Independently take the synthetic inherited source offline.
    query = {"query": "synthetic", "source_id": "git-methods"}
    lab.sql("UPDATE source_catalog SET online=false" + source)
    result = client.http(GROUP + "/knowledge/search", data=query, key="offline")
    require(result["degraded"] and not result["hits"], "offline source did not fail closed")
    client.check_reference(visible=False)
    client.commit(letter("offline-source"))
    client.inbox(degraded=True)
    lab.sql("UPDATE source_catalog SET online=true" + source)
    result = client.http(GROUP + "/knowledge/search", data=query, key="online")
    require(not result["degraded"] and len(result["hits"]) == 1, "source did not recover")
    client.check_reference()
    client.commit(letter("pinned", pin=client.asset))
    client.inbox()
    record("source_offline", degraded=True, mail=True, external_index_tested=False)


def paused_worker(lab, client, worker, count):
    drained(lab, worker)
    sandbox.stop_process(worker)
    require(worker.returncode == 0, "worker did not shut down cleanly")
    for number in range(count):
        client.commit(letter(f"offline-{number}"))
    require(int(lab.sql(PENDING)) == count, "wrong backlog with worker stopped")
    client.inbox()
    client.catch_up(lab)
    require(int(lab.sql(PENDING)) == count, "SSE incorrectly acknowledged outbox")
    started = time.monotonic()
    worker = lab.worker()
    drained(lab, worker)
    elapsed = time.monotonic() - started
    require(elapsed <= 60, "worker recovery exceeded 60 seconds")
    record("worker_recovered", pending_at_restart=count, seconds=round(elapsed, 3))
    return worker


def backup_restore(lab, small):
    read_only(lab)
    # Only change this child's working directory; do not rename or remove a
    # user's console build. The ordinary loopback proxy still serves the API.
    with patch.object(sandbox, "ROOT", lab.root):
        proxy, port = lab.proxy()
    client = Client(lab, port)
    with opened(port, lab.tokens["route-a"], "/console/") as conn, conn.getresponse() as reply:
        require(reply.status == 404, "console unexpectedly mounted")
    worker = lab.worker()
    client.seed(lab, source_reader=True)
    drained(lab, worker)
    record("console_absent", api=True, external_workbench_tested=False)
    with pg16.archive(lab) as wal:
        copy = pg16.base_copy(lab, "restore")
        # The backup alone lacks the claim, state transitions, additional
        # mail, uncertain operation AND the subsequent withdrawal.
        degraded(lab, client)
        worker = paused_worker(lab, client, worker, 2 if small else 24)
        client.revoke()
        path, checkpoint = pg16.save_fences(lab)
        client.drop_reply(lab, letter("lost"))
        drained(lab, worker)
        sandbox.stop_process(worker)
        sandbox.stop_process(proxy)
        previous = snapshot(lab)
    pg16.stop(lab)
    started = time.monotonic()
    pg16.restore(copy, wal)
    # No proxy on a recovered database with an unverifiable ledger.
    try:
        pg16.replay_fences(copy, path, b"wrong checkpoint")
    except Failure:
        record("incomplete_checkpoint_rejected", http_started=False)
    else:
        raise Failure("accepted corrupt revocation checkpoint")
    pg16.replay_fences(copy, path, checkpoint)
    recover(copy, client, previous, has_lost=True, has_before=False)
    record("backup_reconciled", local_seconds=round(time.monotonic() - started, 3),
           site_recovery_tested=False)


def run(args, bins):
    if args.case == "restore":
        with disposable(bins, 384, (*TOOLS, "pg_receivewal")) as lab:
            backup_restore(lab, args.small)
            record("disk_sample", bytes=failover.sample_disk(lab.root))
        return
    phases = (QUICK,) if args.small else (failover.BEFORE, failover.AFTER, failover.ACCEPTED)
    for phase in phases:
        with disposable(bins, 384, TOOLS) as lab:
            switch(lab, phase)
            record("disk_sample", bytes=failover.sample_disk(lab.root))


if __name__ == "__main__":
    options = arguments(__doc__, ("failover", "restore"))
    execute(options, 1500 if options.case == "failover" and options.full else 480, run)
