"""Common guardrails for the D22/D23 drivers. No caller-supplied endpoints."""

import argparse
from contextlib import contextmanager
import hashlib
import os
import re
import resource
import shutil
import signal
import stat
from uuid import uuid4

from tests.ha import failover
from tests.lab import sandbox
from tests.lab.loopback import Failure, MIB, opened, request, require, response, wait_for

EXAMPLES = sandbox.BIN / "examples"
EVENTS = "/ant/v1/events"
record = failover.record


def arguments(doc, cases):
    parser = argparse.ArgumentParser(description=doc, allow_abbrev=False, exit_on_error=False)
    parser.add_argument("case", choices=cases)
    parser.add_argument("--local-disposable", action="store_true", required=True,
                        help="create private synthetic PostgreSQL 16 instances on this host")
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--small", "--quick", action="store_true", help="short workload, debug by default")
    mode.add_argument("--full", action="store_true", help="explicit long/release profile")
    parser.add_argument("--release", action="store_true",
                        help="use release applications without changing workload size; implied by --full")
    if "t04" in cases:
        parser.add_argument("--samples", action="store_true", help="emit per-slot times after the run")
    try:
        args, unknown = parser.parse_known_args()
    except argparse.ArgumentError:
        parser.error("invalid scenario or mode")
    if unknown:
        # Do not echo a value the user may have mistaken for a URL or token.
        parser.error("unexpected options; see --help")
    args.release = args.release or args.full
    return args


def reason(error):
    # TaskGroup wraps even a single failed assertion. Report its fixed label,
    # never exception arguments, SQL, HTTP headers or raw decoder inputs.
    while isinstance(error, BaseExceptionGroup):
        error = error.exceptions[0]
    return str(error) if isinstance(error, Failure) else type(error).__name__


def application_build(release, *, collector=False):
    """Bind a drill to the exact two service binaries and optional site executable."""
    bins = sandbox.BIN.parent / "release" if release else sandbox.BIN
    artifacts = [bins / "ant-proxy", bins / "ant-worker", EXAMPLES / "lab_migrate"]
    if collector:
        artifacts.append(bins / "ant-collector")
    stamps = {}
    for path in artifacts:
        require(path.is_file() and os.access(path, os.X_OK), f"missing executable: {path.name}")
        with path.open("rb") as stream:
            stamps[path.name] = hashlib.file_digest(stream, "sha256").hexdigest()
    record("build", sha256=stamps)
    return bins


def execute(args, seconds, action):
    run_id = uuid4().hex
    profile = "release" if args.release else "debug"
    record("start", run_id=run_id, case=args.case, scope="synthetic-loopback-only",
           profile=profile + ("-small" if args.small else ""), timeout_s=seconds, production=False)
    try:
        require(os.geteuid() != 0, "run as an unprivileged user")
        os.umask(0o077)
        resource.setrlimit(resource.RLIMIT_CORE, (0, 0))
        # Always migrate into this run's private PGDATA. The fast unittest
        # template may live on a different filesystem from the lab socket.
        os.environ.pop("ANTCOLONY_TEST_TEMPLATE", None)
        for sig in (signal.SIGTERM, signal.SIGHUP, signal.SIGALRM):
            signal.signal(sig, failover.interrupted)
        signal.alarm(seconds)
        bins = application_build(args.release, collector=args.case == "t24")
        action(args, bins)
    except (Exception, KeyboardInterrupt) as error:
        record("failed", run_id=run_id, reason=reason(error))
        raise SystemExit(1) from None
    finally:
        signal.alarm(0)
    record("local_pass", run_id=run_id, case=args.case, reduced=args.small, production=False)


class Candidate(sandbox.Lab):
    """Use the selected app build, but always provision via the lab's debug examples."""

    def __init__(self, fixture, bins):
        self.root, self.stack, self.log = fixture.root, fixture.stack, fixture.log
        self.env, self.tokens = fixture.env, fixture.tokens
        self.bins = bins

    def process(self, binary, role, **extra):
        return super().process(self.bins / binary, role, **extra)


def check_directory(root):
    info = root.lstat()
    # pg_ctl -o, recovery commands and conninfo use only these generated paths.
    require(root.is_absolute() and root.resolve() == root and stat.S_ISDIR(info.st_mode)
            and info.st_uid == os.geteuid() and stat.S_IMODE(info.st_mode) == 0o700
            and re.fullmatch(r"/[A-Za-z0-9_./@+-]+", str(root))
            and len(os.fsencode(root)) < 90, "unsafe or overlong private directory")


def check_server(lab):
    check_directory(lab.root)
    data = lab.root / "data"
    require(not data.is_symlink() and data.is_dir(), "invalid PGDATA")
    require(lab.sql(f"""
        SELECT current_setting('server_version_num')::int / 10000 = 16
           AND current_setting('listen_addresses') = '' AND inet_client_addr() IS NULL
           AND current_setting('port') = '5432' AND current_setting('data_directory') = '{data}'
           AND current_setting('unix_socket_directories') = '{lab.root}'
           AND current_setting('fsync') = 'on' AND current_setting('full_page_writes') = 'on'
           AND current_database() = 'antcolony_lab' AND current_user = 'lab_admin'
    """) == "t", "not a private, durable lab PG16 instance")


@contextmanager
def disposable(bins, min_free_mib, tools=()):
    for tool in ("initdb", "pg_ctl", "psql", "postgres", *tools):
        require(shutil.which(tool), f"missing {tool}")
    with sandbox.disposable() as fixture:
        lab = Candidate(fixture, bins)
        check_server(lab)
        free = shutil.disk_usage(lab.root).free // MIB
        require(free >= min_free_mib, f"need {min_free_mib} MiB free after provisioning")
        for tool in ("postgres", *tools):
            version = failover.run(lab.env, [tool, "--version"], timeout=5)
            require(re.search(r"\(PostgreSQL\) 16\.", version), f"PG16 required: {tool}")
        record("provisioned", postgres=lab.sql("SHOW server_version_num"), free_mib=free)
        yield lab
