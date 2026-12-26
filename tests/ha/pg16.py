"""Physical copies of the migrated lab, never an existing PostgreSQL cluster."""

from contextlib import contextmanager
import hashlib
import re
import subprocess

from tests.ha import failover
from tests.ha.business import snapshot
from tests.ha.local import Candidate, check_directory, check_server, record, require, wait_for
from tests.lab import sandbox


def connection(lab):
    return ["-h", lab.root, "-p", "5432", "-U", "lab_admin", "-w"]


def ctl(lab, *args):
    check_directory(lab.root)
    data = lab.root / "data"
    require(data.is_dir() and not data.is_symlink(), "unexpected PGDATA")
    failover.run(lab.env, ["pg_ctl", "-D", data, "-w", "-t", "20", *args], timeout=25)


def stop(lab, *, immediate=False):
    ctl(lab, "stop", "-m", "immediate" if immediate else "fast")
    require(not (lab.root / "data/postmaster.pid").exists()
            and not (lab.root / ".s.PGSQL.5432").exists(), "old server not fenced")


def start(lab, **settings):
    check_directory(lab.root)
    data = lab.root / "data"
    require(not (data / "postmaster.pid").exists(), "refusing to configure running server")
    # All keys/values are fixed below or use the validated private directories.
    with (data / "postgresql.auto.conf").open("a", encoding="ascii") as config:
        for key, value in settings.items():
            require("'" not in value and "\n" not in value, "unexpected setting")
            config.write(f"\n{key} = '{value}'\n")
    options = (f"-k {lab.root} -p 5432 -c listen_addresses='' -c unix_socket_permissions=0700 "
               "-c jit=off -c log_min_error_statement=panic -c log_parameter_max_length_on_error=0")
    ctl(lab, "-l", lab.root / "postgres.log", "-o", options, "start")
    check_server(lab)


def track_commits(lab):
    # messages.created_at is transaction start, NOT commit. Enable the actual
    # PG16 commit record timestamp before the first measured transaction.
    stop(lab)
    start(lab, track_commit_timestamp="on", min_wal_size="32MB", max_wal_size="128MB")
    require(lab.sql("SHOW track_commit_timestamp; SHOW synchronous_commit") == "on\non",
            "commit timestamp tracking or durability unavailable")


def base_copy(source, name):
    root = source.root / name
    root.mkdir(mode=0o700)
    check_directory(root)
    copy = Candidate(sandbox.Lab(root, source.stack), source.bins)
    copy.tokens = source.tokens  # same client-side aliases, not reissued on restore
    data = root / "data"
    failover.run(source.env, ["pg_basebackup", *connection(source), "-D", data,
                              "-X", "stream", "--no-slot", "--checkpoint=fast"], timeout=60)
    failover.run(copy.env, ["pg_verifybackup", data], timeout=45)
    record("base_copy", target=name, verified=True)

    def cleanup():
        if (data / "postmaster.pid").exists():
            stop(copy, immediate=True)

    source.stack.callback(cleanup)
    return copy


def standby(source, name, next_name):
    copy = base_copy(source, name)
    (copy.root / "data/standby.signal").touch()
    start(copy, primary_conninfo=f"host={source.root} port=5432 user=lab_admin "
                                 f"application_name={name} connect_timeout=2",
          synchronous_commit="remote_apply", synchronous_standby_names=f"FIRST 1 ({next_name})",
          wal_retrieve_retry_interval="200ms", wal_receiver_status_interval="1s")
    require(copy.sql("SELECT pg_is_in_recovery()") == "t", "not a standby")
    wait_for(lambda: source.sql(f"""SELECT EXISTS (SELECT FROM pg_stat_replication
             WHERE application_name='{name}' AND state='streaming')""") == "t",
             "standby not streaming")
    return copy


def synchronous(primary, name):
    return primary.sql(f"""
        SELECT NOT pg_is_in_recovery() AND current_setting('synchronous_commit')='remote_apply'
           AND current_setting('synchronous_standby_names')='FIRST 1 ({name})'
           AND EXISTS (SELECT FROM pg_stat_replication WHERE application_name='{name}'
                AND state='streaming' AND sync_state='sync'
                AND flush_lsn IS NOT NULL AND replay_lsn IS NOT NULL)
    """) == "t"


def replicate(a):
    b = standby(a, "b", "c")
    c = standby(b, "c", "unavailable")
    a.sql("""
        ALTER SYSTEM SET synchronous_commit = 'remote_apply';
        ALTER SYSTEM SET synchronous_standby_names = 'FIRST 1 (b)';
        SELECT pg_reload_conf();
    """)
    wait_for(lambda: synchronous(a, "b"), "A has no synchronous B")
    record("sync", primary="a", standby="b", commit="remote_apply")
    return b, c


def promote(b, watermark, previous):
    wait_for(lambda: b.sql("SELECT " + watermark.condition()) == "t",
             "candidate missing acknowledged WAL")
    # Check every business row while B is still a read-only standby, before
    # opening a new timeline or allowing any client to repair the evidence.
    require(snapshot(b) == previous, "candidate differs from pre-failure business snapshot")
    record("candidate", receive_lsn=b.sql("SELECT pg_last_wal_receive_lsn()"),
           replay_lsn=b.sql("SELECT pg_last_wal_replay_lsn()"), snapshot_verified=True)
    ctl(b, "promote")
    wait_for(lambda: synchronous(b, "c"), "promoted B has no synchronous C")
    record("sync", primary="b", standby="c", commit="remote_apply",
           timeline=b.sql("SELECT left(pg_walfile_name(pg_current_wal_lsn()),8)"))


@contextmanager
def archive(lab):
    # A separate WAL consumer starts BEFORE the base backup. A complete segment
    # through the named restore point is required; never fall back to the source.
    path = lab.root / "archive"
    path.mkdir(mode=0o700)
    proc = subprocess.Popen(
        ["pg_receivewal", *connection(lab), "--synchronous", "--no-loop", "-D", path],
        env=lab.env, cwd=lab.root, stdin=subprocess.DEVNULL, stdout=lab.log, stderr=lab.log,
    )
    try:
        wait_for(lambda: proc.poll() is None and lab.sql("""
            SELECT count(*) FROM pg_stat_replication WHERE state='streaming'
        """) == "1", "WAL archive did not start")
        yield path
        segment = lab.sql("SELECT pg_walfile_name(pg_create_restore_point('d23_complete'))")
        require(re.fullmatch(r"[0-9A-F]{24}", segment), "invalid end segment")
        lab.sql("SELECT pg_switch_wal()")
        wait_for(lambda: proc.poll() is None and (path / segment).is_file(),
                 "missing completed WAL segment")
        record("archived", through=segment)
    finally:
        sandbox.stop_process(proc)


def restore(copy, archive_path):
    (copy.root / "data/recovery.signal").touch()
    start(copy, primary_conninfo="", recovery_target_name="d23_complete",
          recovery_target_action="promote", recovery_target_timeline="current",
          restore_command=f'/bin/cp {archive_path}/%f "%p"')
    wait_for(lambda: copy.sql("SELECT NOT pg_is_in_recovery()") == "t",
             "did not reach restore point")


def save_fences(lab):
    path = lab.root / "fences.csv"
    lab.sql(f"""COPY (
        SELECT 'identity',to_jsonb(x) FROM revocation_log x
        UNION ALL SELECT 'source',to_jsonb(y) FROM source_reader_revocations y
        ORDER BY 1,2) TO '{path}' WITH CSV""")
    data = path.read_bytes()
    require(data.count(b"\n") == 3, "incomplete independent member/binding/source ledger")
    return path, hashlib.sha256(data).digest()


def replay_fences(copy, path, checkpoint):
    require(path.is_file() and not path.is_symlink()
            and hashlib.sha256(path.read_bytes()).digest() == checkpoint,
            "missing or corrupt independent revocation copy")
    # Still no HTTP listener. Reject a divergent WAL copy, then exercise a
    # lagging snapshot (stale active flags + no fences) inside a savepoint.
    # Replay must itself restore denial. Preserve the real WAL-restored flags.
    result = copy.sql(f"""
        BEGIN;
        CREATE TEMP TABLE journal_rows (kind text, payload jsonb) ON COMMIT DROP;
        COPY journal_rows FROM '{path}' WITH CSV;
        CREATE TEMP TABLE journal ON COMMIT DROP AS
            SELECT (jsonb_populate_record(NULL::revocation_log,payload)).*
              FROM journal_rows WHERE kind='identity';
        CREATE TEMP TABLE denials ON COMMIT DROP AS
            SELECT (jsonb_populate_record(NULL::source_reader_revocations,payload)).*
              FROM journal_rows WHERE kind='source';
        SELECT NOT EXISTS (SELECT * FROM revocation_log EXCEPT ALL SELECT * FROM journal);
        SELECT NOT EXISTS (SELECT * FROM source_reader_revocations EXCEPT ALL SELECT * FROM denials);
        SAVEPOINT stale;
        TRUNCATE revocation_log,source_reader_revocations;
        UPDATE group_members SET active=true WHERE workspace_id='lab' AND owner_id='user-c';
        UPDATE group_agents SET active=true WHERE workspace_id='lab' AND agent_id='review-c';
        UPDATE sessions SET revoked_at=NULL WHERE workspace_id='lab' AND agent_id='review-c';
        SELECT count(*) FROM current_bindings WHERE workspace_id='lab' AND agent_id='review-c';
        SELECT count(*) FROM readable_assets WHERE workspace_id='lab' AND agent_id='review-c';
        INSERT INTO source_reader_revocations SELECT * FROM denials;
        SELECT count(*) FROM readable_assets WHERE workspace_id='lab' AND agent_id='review-c';
        SELECT count(*) FROM current_bindings WHERE workspace_id='lab' AND agent_id='review-c';
        INSERT INTO revocation_log SELECT * FROM journal;
        SELECT count(*) FROM current_bindings WHERE workspace_id='lab' AND agent_id='review-c';
        ROLLBACK TO stale;
        INSERT INTO revocation_log SELECT * FROM journal WHERE true ON CONFLICT DO NOTHING;
        INSERT INTO source_reader_revocations SELECT * FROM denials WHERE true ON CONFLICT DO NOTHING;
        SELECT NOT EXISTS (SELECT * FROM journal EXCEPT ALL SELECT * FROM revocation_log);
        SELECT NOT EXISTS (SELECT * FROM denials EXCEPT ALL SELECT * FROM source_reader_revocations);
        SELECT count(*) FROM current_bindings WHERE workspace_id='lab' AND agent_id='review-c';
        COMMIT;
    """)
    require(result == "t\nt\n1\n1\n0\n1\n0\nt\nt\n0", "independent revocation replay failed")
    record("fences_verified", rows=3, identity=2, source=1, stale_access_denied=True)
