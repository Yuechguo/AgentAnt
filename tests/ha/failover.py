"""D35/T26: process-level PostgreSQL 16 drill, never an operator's failover tool."""

import argparse
import json
import os
from pathlib import Path
import re
import resource
import signal
import subprocess
import sys
import tempfile
import time
import uuid
from contextlib import ExitStack, contextmanager
from dataclasses import dataclass


PORT = "55432"  # Only a Unix socket filename suffix; TCP is disabled.
BEFORE, AFTER, ACCEPTED = "before_commit", "after_commit_no_reply", "accepted"

# A single synthetic actor, scope and claim payload. No application migrations.
SCHEMA = """
CREATE TABLE claim (k text PRIMARY KEY, item text UNIQUE, agent text,
                    item_version int, assignment_epoch int);
CREATE TABLE receipt (k text PRIMARY KEY, item text, item_version int,
                      assignment_epoch int, status text);
CREATE TABLE audit (k text PRIMARY KEY, actor text, action text);
CREATE TABLE outbox (k text PRIMARY KEY, event_id text UNIQUE, kind text);
"""

SNAPSHOT = """
SELECT 'claim', concat_ws('|', k, item, agent, item_version, assignment_epoch) FROM claim
UNION ALL
SELECT 'receipt', concat_ws('|', k, item, item_version, assignment_epoch, status) FROM receipt
UNION ALL
SELECT 'audit', concat_ws('|', k, actor, action) FROM audit
UNION ALL
SELECT 'outbox', concat_ws('|', k, event_id, kind) FROM outbox
"""


def transaction(key):
    # Only internally generated keys. Replaying the same request inserts no rows.
    return f"""
    BEGIN;
    WITH fresh AS (
        INSERT INTO receipt VALUES ('{key}', 'item-{key}', 2, 1, 'claimed')
        ON CONFLICT (k) DO NOTHING RETURNING *
    ), business AS (
        INSERT INTO claim SELECT k, item, 'ant', item_version, assignment_epoch FROM fresh
    ), logged AS (
        INSERT INTO audit SELECT k, 'ant', 'claim' FROM fresh
    )
    INSERT INTO outbox SELECT k, 'event-' || k, 'claimed' FROM fresh;
    """


def lookup(key):
    return f"SELECT k, item, item_version, assignment_epoch, status FROM receipt WHERE k='{key}';"


def expected_receipt(key):
    return f"{key}|item-{key}|2|1|claimed"


def record(event, **fields):
    print(json.dumps({"event": event, **fields}), flush=True)


def require(condition, reason):
    if not condition:
        raise RuntimeError(reason)


@dataclass(frozen=True)
class Watermark:
    local_flush: str
    sync_flush: str
    sync_replay: str

    @classmethod
    def capture(cls, primary):
        # Local WAL can end partway through a record, or contain unrelated
        # work after the last remote_apply acknowledgement. Compare like
        # positions, using only feedback from the selected synchronous B.
        row = primary.sql("""
            SELECT pg_current_wal_flush_lsn(), flush_lsn, replay_lsn
            FROM pg_stat_replication
            WHERE NOT pg_is_in_recovery() AND current_setting('synchronous_commit')='remote_apply'
              AND current_setting('synchronous_standby_names')='FIRST 1 (b)'
              AND application_name='b' AND state='streaming' AND sync_state='sync'
        """)
        fields = row.split("|")
        require(len(fields) == 3 and all(re.fullmatch(r"[0-9A-F]{1,8}/[0-9A-F]{1,8}", x) for x in fields),
                "missing or ambiguous synchronous WAL feedback")
        local, flushed, applied = (tuple(int(n, 16) for n in x.split("/")) for x in fields)
        require(local >= flushed >= applied > (0, 0), "inconsistent synchronous WAL feedback")
        return cls(*fields)

    def condition(self):
        return f"""pg_is_in_recovery()
            AND pg_last_wal_receive_lsn() >= '{self.sync_flush}'::pg_lsn
            AND pg_last_wal_replay_lsn() >= '{self.sync_replay}'::pg_lsn"""

    def fenced(self):
        record("fenced", old_primary="a", flush_lsn=self.local_flush,
               sync_flush_lsn=self.sync_flush, sync_replay_lsn=self.sync_replay)


def environment(root):
    # Allowlist: no inherited PG*, service/hostaddr, psqlrc or user temp path.
    return {
        "PATH": os.pathsep.join(os.path.abspath(p) for p in os.get_exec_path()),
        "LD_LIBRARY_PATH": os.environ.get("LD_LIBRARY_PATH", ""),
        "LC_ALL": "C",
        "TZ": "UTC",
        "HOME": str(root),
        "TMPDIR": str(root),
        "PGPASSFILE": str(root / "no-passfile"),
        "PGCONNECT_TIMEOUT": "2",
    }


def run(env, args, timeout=15):
    result = subprocess.run(
        args, env=env, cwd=env["HOME"], stdin=subprocess.DEVNULL,
        capture_output=True, text=True, timeout=timeout,
    )
    # Canceling a SyncRep wait can produce a WARNING even with a COMMIT tag.
    if result.returncode or (args[0] == "psql" and result.stderr.strip()):
        raise RuntimeError(f"{args[0]} ({result.returncode}): {result.stderr.strip()}")
    return result.stdout.strip()


class Node:
    def __init__(self, root, name, sync, upstream=None):
        self.env = environment(root)
        self.name = name
        self.standby = sync
        self.sync = f"FIRST 1 ({sync})"
        self.upstream = upstream
        self.data = root / name
        self.socket = root / f"{name}.sock"
        self.log = root / f"{name}.log"
        self.connection = ["-h", str(self.socket), "-p", PORT, "-U", "d35"]
        self.psql = ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", *self.connection, "-d", "postgres"]
        self.process = None

    def create(self):
        self.socket.mkdir(mode=0o700)
        if self.upstream is None:
            run(self.env, [
                "initdb", "-D", self.data, "-U", "d35", "--no-locale", "-E", "UTF8",
                "--auth-local=trust", "--auth-host=reject", "--wal-segsize=1",
            ], timeout=30)
        else:
            run(self.env, [
                "pg_basebackup", *self.upstream.connection, "-w", "-D", self.data,
                "-X", "stream", "--no-slot", "--checkpoint=fast",
            ], timeout=30)
            (self.data / "standby.signal").touch()
        self.start()

    def start(self):
        settings = [
            "listen_addresses=", "unix_socket_permissions=0700",
            "fsync=on", "full_page_writes=on", "wal_level=replica", "hot_standby=on",
            "synchronous_commit=remote_apply", f"synchronous_standby_names={self.sync}",
            "shared_buffers=16MB", "max_connections=20", "max_wal_senders=5",
            "min_wal_size=4MB", "max_wal_size=32MB", "wal_keep_size=8MB",
            "wal_retrieve_retry_interval=200ms", "wal_receiver_status_interval=1s",
        ]
        if self.upstream:
            settings.append(
                f"primary_conninfo=host={self.upstream.socket} port={PORT} user=d35 "
                f"application_name={self.name} connect_timeout=2"
            )
        args = ["postgres", "-D", self.data, "-k", self.socket, "-p", PORT]
        for setting in settings:
            args.extend(["-c", setting])
        # Foreground child handles, never a pid obtained from a shared service.
        with self.log.open("ab") as log:
            self.process = subprocess.Popen(
                args, env=self.env, cwd=self.env["HOME"], start_new_session=True,
                stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT,
            )
        self.wait(f"pg_is_in_recovery() = {bool(self.upstream)}", startup=True)
        require(self.sql("""
            SELECT current_setting('server_version_num')::int / 10000 = 16
               AND current_setting('listen_addresses') = '' AND inet_client_addr() IS NULL
               AND current_setting('fsync') = 'on' AND current_setting('full_page_writes') = 'on'
        """) == "t", f"{self.name}: unsafe server configuration")

    def stop(self, crash=False):
        child = self.process
        if child is None or child.poll() is not None:
            require(not crash, "old primary exited before fault injection")
            return
        # SIGQUIT = PostgreSQL immediate shutdown; SIGINT = fast shutdown.
        child.send_signal(signal.SIGQUIT if crash else signal.SIGINT)
        try:
            child.wait(timeout=10)
        except subprocess.TimeoutExpired:
            child.send_signal(signal.SIGQUIT)
            try:
                child.wait(timeout=5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait(timeout=5)
            raise RuntimeError(f"{self.name}: shutdown timeout")
        require(not (self.socket / f".s.PGSQL.{PORT}").exists()
                and not (self.data / "postmaster.pid").exists(), f"{self.name}: not fenced")
        self.process = None

    def sql(self, *statements):
        args = self.psql.copy()
        for statement in statements:
            args.extend(["-c", statement])
        return run(self.env, args)

    def wait(self, condition, startup=False):
        deadline = time.monotonic() + 15
        while time.monotonic() < deadline:
            if self.process.poll() is not None:
                break
            try:
                if self.sql(f"SELECT {condition}") == "t":
                    return
            except RuntimeError:
                if not startup:
                    raise
            time.sleep(0.1)
        raise RuntimeError(f"{self.name}: failed waiting for {condition}: {self.log.read_text()[-1500:]}")

    def sync_condition(self):
        return f"""
            NOT pg_is_in_recovery()
            AND current_setting('synchronous_commit') = 'remote_apply'
            AND current_setting('synchronous_standby_names') = '{self.sync}'
            AND EXISTS (SELECT FROM pg_stat_replication WHERE application_name = '{self.standby}'
                AND state = 'streaming' AND sync_state = 'sync'
                AND flush_lsn IS NOT NULL AND replay_lsn IS NOT NULL)
        """

    def wait_sync(self):
        self.wait(self.sync_condition())
        record("sync", primary=self.name, standby=self.standby, commit="remote_apply")

    def can_confirm(self):
        return self.sql("SELECT " + self.sync_condition()) == "t"


def write(node, key, ledger):
    record("request", node=node.name, key=key)
    # Also guard read-only same-key replays, which may generate no commit WAL.
    require(node.can_confirm(), "write refused: no synchronous standby")
    reply = node.sql(transaction(key), "COMMIT;", lookup(key))
    require(node.can_confirm(), "lost synchronous standby: result unknown")
    require(reply == expected_receipt(key), f"bad receipt: {reply!r}")
    ledger[key] = reply
    record("client_receipt", node=node.name, receipt=reply)


def reconcile(node, ledger):
    expected = []
    for key, reply in ledger.items():
        expected.extend([
            f"claim|{key}|item-{key}|ant|2|1", f"receipt|{reply}",
            f"audit|{key}|ant|claim", f"outbox|{key}|event-{key}|claimed",
        ])
    # One snapshot and a multiset comparison: also catches extra/orphan rows.
    actual = sorted(node.sql(SNAPSHOT).splitlines())
    require(actual == sorted(expected), f"{node.name}: expected {sorted(expected)}, got {actual}")
    record("reconciled", node=node.name, keys=sorted(ledger), rows=len(actual))


@contextmanager
def pending(node, key, phase):
    # -f - holds the same connection open at an explicit application boundary.
    args = [*node.psql, "-c", transaction(key)]
    if phase != BEFORE:
        args.extend(["-c", "COMMIT;"])
    args.extend(["-c", lookup(key)] if phase == "no_sync" else ["-f", "-"])
    client = subprocess.Popen(
        args, env={**node.env, "PGAPPNAME": "d35_pending"}, cwd=node.env["HOME"],
        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True,
    )
    try:
        yield client
    finally:
        if client.poll() is None:
            client.kill()
            client.communicate(timeout=5)


def wait_client(node, condition):
    node.wait(f"""EXISTS (SELECT FROM pg_stat_activity
              WHERE application_name = 'd35_pending' AND {condition})""")


def no_sync(primary, standby, ledger):
    key = "no_sync"
    standby.stop()
    primary.wait(f"""NOT EXISTS (SELECT FROM pg_stat_replication)
                 AND current_setting('synchronous_standby_names') = '{primary.sync}'""")
    require(not primary.can_confirm(), "confirmation gate did not close")
    # Exercise the database barrier too, as if the standby disappeared in flight.
    record("request", node=primary.name, key=key)
    with pending(primary, key, "no_sync") as client:
        wait_client(primary, "wait_event = 'SyncRep' AND query = 'COMMIT;'")
        try:
            client.communicate(timeout=1)
        except subprocess.TimeoutExpired:
            wait_client(primary, "wait_event = 'SyncRep' AND query = 'COMMIT;'")
        else:
            raise RuntimeError("COMMIT returned without a synchronous standby")
        # Drop only this psql client. Do not cancel the server's COMMIT wait.
        client.kill()
        out, _ = client.communicate(timeout=5)
        require(client.returncode == -signal.SIGKILL and not out.strip(),
                "unexpected response without a synchronous standby")
    record("unknown", key=key, wait_event="SyncRep", client_receipt=False)
    standby.start()
    primary.wait_sync()
    write(primary, "restored", ledger)
    # A lost client does not roll back an already locally committed transaction.
    result = primary.sql(lookup(key))
    require(result == expected_receipt(key), "could not resolve the SyncRep wait")
    record("resolved", key=key, receipt=result)
    ledger[key] = result
    reconcile(primary, ledger)
    reconcile(standby, ledger)


def sample_disk(root):
    total = 0
    for entry in root.rglob("*"):
        try:
            total += entry.lstat().st_blocks * 512
        except FileNotFoundError:  # transient WAL and socket files
            continue
    require(total < 500_000_000, f"temporary space exceeded: {total} bytes")
    return total


def drill(root, phase):
    record("case", phase=phase)
    # Cascading C follows B across promotion. It is not counted as a second
    # synchronous copy on A; B must have its own synchronous C before accepting.
    a = Node(root, "a", "b")
    b = Node(root, "b", "c", a)
    c = Node(root, "c", "unavailable", b)
    with ExitStack() as cleanup:
        for node in (a, b, c):
            cleanup.callback(node.stop)
            node.create()
        a.wait_sync()
        b.wait("EXISTS (SELECT FROM pg_stat_replication WHERE application_name='c' AND state='streaming')")
        a.sql(SCHEMA)
        disk = sample_disk(root)
        ledger = {}  # Independent client state, never reconstructed from the DB.
        write(a, "seed", ledger)
        # Before COMMIT, the required prefix stops at the previous accepted write.
        watermark = Watermark.capture(a)
        if phase == ACCEPTED:
            write(a, phase, ledger)
        else:
            record("request", node=a.name, key=phase)
            client = cleanup.enter_context(pending(a, phase, phase))
            if phase == BEFORE:
                wait_client(a, "state = 'idle in transaction' AND backend_xid IS NOT NULL")
            else:
                wait_client(a, "state = 'idle' AND query = 'COMMIT;'")
        if phase != BEFORE:
            watermark = Watermark.capture(a)
        started = time.monotonic()
        a.stop(crash=True)
        watermark.fenced()
        if phase != ACCEPTED:
            remaining = ("COMMIT;\n" if phase == BEFORE else "") + lookup(phase) + "\n"
            out, _ = client.communicate(input=remaining, timeout=5)
            require(client.returncode != 0 and not out.strip(), f"{phase}: expected a lost response")
            record("unknown", key=phase, client_receipt=False)

        b.wait(watermark.condition())
        # A matching LSN alone must not permit promotion with a missing row.
        reconcile(b, {**ledger, phase: expected_receipt(phase)} if phase == AFTER else ledger)
        record("candidate", node=b.name, replay_lsn=b.sql("SELECT pg_last_wal_replay_lsn()"))
        run(b.env, ["pg_ctl", "-D", b.data, "-w", "-t", "12", "promote"])
        record("promoted", node=b.name, timeline=b.sql("SELECT left(pg_walfile_name(pg_current_wal_lsn()), 8)"))
        b.wait_sync()
        result = b.sql(lookup(phase))
        require(result == ("" if phase == BEFORE else expected_receipt(phase)),
                f"{phase}: unexpected resolution {result!r}")
        record("resolved", key=phase, receipt=result or None)
        if phase == AFTER:
            ledger[phase] = result
        reconcile(b, ledger)  # Check for loss/partial writes before any replay.
        if phase != ACCEPTED:
            write(b, phase, ledger)  # Same key: execute once or return prior result.
        write(b, "probe", ledger)
        reconcile(b, ledger)
        reconcile(c, ledger)
        elapsed = time.monotonic() - started
        record("read_write_reconciled", phase=phase, seconds=round(elapsed, 3))
        require(elapsed <= 300, "local recovery exceeded 300 s")
        if phase == ACCEPTED:
            no_sync(b, c, ledger)
        record("disk_sample", phase=phase, bytes=max(disk, sample_disk(root)))


def main():
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--local-disposable", action="store_true", required=True,
                        help="create and destroy only private local test clusters")
    parser.parse_args()
    require(os.geteuid() != 0, "run as an unprivileged user")
    os.umask(0o077)
    resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
    run_id = uuid.uuid4().hex
    record("start", run_id=run_id, scope="local-process-only", test="D35/T26")
    for phase in (BEFORE, AFTER, ACCEPTED):
        # Sequential teardown bounds disk use and makes each injection independent.
        with tempfile.TemporaryDirectory(prefix="ant-d35-", dir="/tmp") as directory:
            root = Path(directory)
            require(root.stat().st_mode & 0o777 == 0o700, "unsafe temporary directory")
            if phase == BEFORE:
                env = environment(root)
                for tool in ("initdb", "postgres", "pg_ctl", "pg_basebackup", "psql"):
                    version = run(env, [tool, "--version"], timeout=5)
                    require(re.search(r"\(PostgreSQL\) 16\.", version), f"need PG16: {version}")
                    record("tool", version=version)
            drill(root, phase)
    record("local_pass", run_id=run_id, production_g0=False)


def interrupted(signum, _frame):
    raise KeyboardInterrupt(f"signal {signum}")


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGHUP, interrupted)
    try:
        main()
    except (Exception, KeyboardInterrupt) as error:
        print(f"D35/T26 FAILED: {error}", file=sys.stderr)
        sys.exit(1)
