"""An isolated, short-lived PostgreSQL and loopback proxy for synthetic data only."""

import contextlib
from functools import cache
import hashlib
import os
from pathlib import Path
import re
import secrets
import selectors
import shutil
import signal
import subprocess
import tempfile
from urllib.parse import quote

ROOT = Path(__file__).resolve().parents[2]
BIN = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")).resolve() / "debug"
DB = "agentant_lab"
# Keep the socket in one of the two roots accepted by the lab-only Rust binaries.
LAB_PARENT = "/dev/shm" if os.environ.get("TMPDIR") == "/dev/shm" else "/tmp"


@cache
def template():
    # In a single test runner, migrate once and clone a *stopped*, unseeded
    # cluster. No database, role grants, session or socket is shared by tests.
    # Never used for restore/failover, the interactive sandbox or normal runs.
    tmp = Path("/dev/shm")
    directory = tmp if tmp.is_dir() and shutil.disk_usage(tmp).free > 512 * 1024**2 else Path("/tmp")
    return tempfile.TemporaryDirectory(prefix="ant-schema-", dir=directory)


@cache
def fixture_sql():
    # Freeze the role definitions together with the migration version for
    # this runner even when a different local build is being prepared.
    return "\n".join(p.read_text(encoding="utf-8") for p in (
        *sorted((ROOT / "db/grants").glob("*.sql")),
        Path(__file__).with_name("jobs.sql"),
        Path(__file__).with_name("seed.sql"),
    ))


def clean_env(root):
    # Do not give test servers, clients or psql the invoking user's credentials,
    # DB settings, proxy variables, configuration files or login directory.
    return {
        "PATH": os.pathsep.join(os.path.abspath(p) for p in os.get_exec_path()),
        "LD_LIBRARY_PATH": os.environ.get("LD_LIBRARY_PATH", ""),
        "HOME": str(root),
        "TMPDIR": str(root),
        "PGPASSFILE": str(root / "no-passfile"),
        "PGCONNECT_TIMEOUT": "3",
        "LC_ALL": "C.UTF-8",
        "TZ": "UTC",
    }


def stop_process(proc):
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
            proc.wait()
    if proc.stdout:
        proc.stdout.close()


class Lab:
    # The D03 compatibility test runs each build with its own CLI and settings.
    cli_name = "agentant"

    def settings(self, **values):
        return {f"{self.cli_name.upper()}_{key}": value for key, value in values.items()}

    def __init__(self, root, stack):
        self.root = root
        self.stack = stack
        self.tokens = {}
        self.env = clean_env(root)
        self.log = stack.enter_context((root / "service.log").open("w"))

    def sql(self, sql, database=DB):
        result = subprocess.run(
            ["psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-h", str(self.root),
             "-p", "5432", "-U", "lab_admin", "-d", database],
            env=self.env, input=sql, text=True, stdout=subprocess.PIPE, check=True, timeout=15,
        )
        return result.stdout.strip()

    def provision(self, *, empty_group=False):
        data = self.root / "data"
        snapshot = None
        if os.environ.get("AGENTANT_TEST_TEMPLATE") == "1":
            directory = Path(template().name)
            snapshot = directory / "baseline"
            data = Path(self.stack.enter_context(tempfile.TemporaryDirectory(dir=directory))) / "data"
        cloned = snapshot is not None and snapshot.is_dir()
        if cloned:
            shutil.copytree(snapshot, data)
        else:
            subprocess.run(
                ["initdb", "-D", data, "-U", "lab_admin", "--no-locale", "-E", "UTF8",
                 "--auth-local=trust", "--auth-host=reject"],
                env=self.env, check=True, stdout=self.log, timeout=60,
            )
        # No TCP listener, no shared socket directory, no inherited database URL.
        ctl = ["pg_ctl", "-D", data, "-w", "-t", "20"]
        options = (
            f"-k {self.root} -p 5432 -c listen_addresses='' -c unix_socket_permissions=0700 "
            "-c jit=off -c log_min_error_statement=panic -c log_parameter_max_length_on_error=0"
        )
        def shutdown():
            if (data / "postmaster.pid").exists():
                subprocess.run([*ctl, "stop", "-m", "fast"], env=self.env, check=True, stdout=self.log)

        self.stack.callback(shutdown)
        def start():
            subprocess.run(
                [*ctl, "-l", self.root / "postgres.log", "-o", options, "start"],
                env=self.env, check=True, stdout=self.log,
            )
        start()
        if not cloned:
            self.sql(f"CREATE DATABASE {DB};", database="postgres")
            subprocess.run(
                [BIN / "examples/lab_migrate"],
                env={**self.env, "AGENTANT_LAB_SOCKET": str(self.root)}, check=True, timeout=90,
            )
            if snapshot is not None:
                shutdown()
                shutil.copytree(data, snapshot.with_suffix(".staging"))
                snapshot.with_suffix(".staging").rename(snapshot)
                start()
        # One transaction and one psql process for all roles and fixture identities.
        seed = fixture_sql()
        initial = "d03-baseline" if empty_group else "pd-routing"
        self.sql("\n".join([
            "BEGIN;",
            seed.replace("'pd-routing'", f"'{initial}'"),
            *(self.proof_sql(p, p) for p in ("user-a", "user-b", "user-c")),
            self.proof_sql("other-user-b", "user-b", "other"),
            *(self.session_sql(a, a, group=initial) for a in ("route-a", "cache-b", "review-c")),
            self.session_sql("second-device", "route-a", group=initial),
            self.session_sql("isolated", "route-a", group="isolated-lab"),
            self.session_sql("other-workspace", "cache-b", workspace="other", group=initial),
            "COMMIT;",
        ]))

    def mint_digest(self, alias):
        # Only fixture constants are used here. Raw credentials never enter
        # psql, the service's arguments or its environment.
        token = secrets.token_urlsafe(32)
        self.tokens[alias] = token
        return hashlib.sha256(token.encode()).hexdigest()

    def proof_sql(self, alias, person, workspace="lab"):
        # Simulate the upstream issuer. The public API cannot create people or proofs.
        digest = self.mint_digest(alias)
        return f"""
            INSERT INTO login_proofs (token_hash,workspace_id,owner_id,expires_at)
            VALUES (decode('{digest}','hex'),'{workspace}','{person}',now()+interval '1 hour');
        """

    def session_sql(self, alias, agent, group="pd-routing", workspace="lab", epoch=1):
        digest = self.mint_digest(alias)
        return f"""
            INSERT INTO sessions (token_hash, workspace_id, group_id, agent_id, membership_epoch, expires_at)
            VALUES (decode('{digest}', 'hex'), '{workspace}', '{group}', '{agent}', {epoch},
                    now() + interval '1 hour');
        """

    def session(self, alias, agent, **scope):
        self.sql(self.session_sql(alias, agent, **scope))

    def owner(self, label):
        if label not in ("a", "b", "c"):
            raise ValueError("Unknown synthetic person")
        name = f"owner-{label}"
        if name not in self.tokens:
            digest = self.mint_digest(name)
            self.sql(f"""INSERT INTO owner_logins (workspace_id,owner_id,token_hash,device_id,expires_at)
                VALUES ('lab','user-{label}',decode('{digest}','hex'),'lab-{label}',now()+interval '1 hour')""")
        return name

    def site(self, source_id, group="pd-routing"):
        if source_id == "triage-internal":
            if group != "triage-core":
                raise ValueError("The internal case has a separate group")
        elif source_id not in ("git-methods", "svc-results") or not re.fullmatch(r"[a-z0-9-]{1,80}", group):
            raise ValueError("Unknown synthetic source or group")
        name = f"site-{source_id}-{group}"
        digest = self.mint_digest(name)
        self.sql(f"""INSERT INTO site_keys (workspace_id,group_id,source_id,token_hash,expires_at)
            VALUES ('lab','{group}','{source_id}',decode('{digest}','hex'),now()+interval '1 hour')""")
        return self.tokens[name]

    def process(self, binary, role, **extra):
        url = f"postgresql://{role}@localhost:5432/{DB}?host={quote(str(self.root), safe='')}&sslmode=disable"
        proc = subprocess.Popen(
            [BIN / binary], cwd=ROOT, stdout=subprocess.PIPE, stderr=self.log, text=True,
            env={**self.env, **self.settings(DATABASE_URL=url), **extra},
        )
        self.stack.callback(stop_process, proc)
        return proc

    def proxy(self, port=0, **extra):
        return self.listener("ant_proxy", port, **extra)

    def ingest(self, port=0, **extra):
        return self.listener("ant_ingest", port, **self.settings(INGEST_ONLY="1"), **extra)

    def listener(self, role, port, **extra):
        proc = self.process("ant-proxy", role, **self.settings(BIND=f"127.0.0.1:{port}"), **extra)
        with selectors.DefaultSelector() as ready:
            ready.register(proc.stdout, selectors.EVENT_READ)
            if not ready.select(15):
                raise RuntimeError("Proxy startup timed out")
        line = proc.stdout.readline().strip()
        if not line.startswith("Listening on http://127.0.0.1:"):
            # Do not dump logs or environment variables into a failure report.
            codes = re.findall(r"SQLSTATE [A-Z0-9]{5}", (self.root / "service.log").read_text())
            raise RuntimeError(f"{role} listener did not start (last database codes: {codes[-3:]})")
        return proc, int(line.rsplit(":", 1)[1])

    def worker(self):
        return self.process("ant-worker", "ant_worker")

    def export_fixture(self, alias, name=None):
        path = self.root / (name or alias)
        path.touch(mode=0o600, exist_ok=False)
        path.write_text(self.tokens[alias], encoding="ascii")

    def knowledge_demo(self):
        from tests.isolation.git_methods import git_methods

        service, port = self.ingest(int(os.environ.get("AGENTANT_LAB_INGEST_PORT", "8788")))
        git, history = self.stack.enter_context(git_methods())
        # The generated repository ends with a deletion. Point its branch at
        # the revised fixture so both a positive and negative result are visible.
        subprocess.run(["git", "-C", git, "update-ref", "refs/heads/main", history["revised"]["commit"]],
                       env={**self.env, "GIT_CONFIG_NOSYSTEM": "1", "GIT_CONFIG_GLOBAL": os.devnull},
                       check=True, timeout=10)
        (self.root / "sites").mkdir(mode=0o700)
        for alias in ("git-methods", "svc-results"):
            self.site(alias)
            self.export_fixture(f"site-{alias}-pd-routing", f"sites/{alias}")
        print(f"Internal collector endpoint: http://127.0.0.1:{port}")
        print(f"Site identities only: {self.root}/sites/{{git-methods,svc-results}}")
        print(f"Synthetic git-methods root: {git}")
        print(f"Synthetic svc-results root: {ROOT / 'tests/fixtures/svc-results'}")
        return service


@contextlib.contextmanager
def disposable(*, empty_group=False):
    if os.geteuid() == 0:
        raise RuntimeError("Run the sandbox as a non-root user")
    with contextlib.ExitStack() as stack:
        root = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="ant-lab-", dir=LAB_PARENT)))
        lab = Lab(root, stack)
        for tool in ("initdb", "pg_ctl", "psql"):
            if not shutil.which(tool):
                raise RuntimeError(f"Missing {tool}; add PostgreSQL 16 bin to PATH")
            version = subprocess.check_output([tool, "--version"], env=lab.env, text=True, timeout=5)
            if not re.search(r"\(PostgreSQL\) 16\.", version):
                raise RuntimeError(f"PostgreSQL 16 expected: {version.strip()}")
        lab.provision(empty_group=empty_group)
        yield lab


def main():
    # A script invocation may not include the checkout root on sys.path.
    import argparse
    import sys
    sys.path.insert(0, str(ROOT))
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--knowledge", action="store_true", help="Add a separate local ingest listener")
    mode.add_argument("--support", action="store_true", help="Synthetic FDE desk, no model")
    mode.add_argument("--mock-model", action="store_true", help="Fixed local mock, no support desk")
    args = parser.parse_args()
    knowledge = args.knowledge or os.environ.get("AGENTANT_LAB_INGEST") == "1"
    if knowledge and (args.support or args.mock_model):
        parser.error("Choose one isolated demo at a time")
    os.environ.pop("AGENTANT_TEST_TEMPLATE", None)

    def shutdown(*_):
        raise KeyboardInterrupt

    signal.signal(signal.SIGTERM, shutdown)
    signal.signal(signal.SIGHUP, shutdown)
    try:
        with disposable() as lab:
            options = {}
            if args.mock_model:
                from tests.lab import model_lab
                model_lab.prepare(lab)
                mock = lab.stack.enter_context(model_lab.upstream(demo=True))
                options.update(mock.env)
                print("Local openai-mock only. Forwarding and capture require explicit Owner grants.")
            elif args.support:
                options["AGENTANT_FDE_LAB"] = "1"
            proxy, port = lab.proxy(int(os.environ.get("AGENTANT_LAB_PORT", "8787")), **options)
            worker = lab.worker()
            for name in ("route-a", "cache-b", "review-c", "isolated", "user-a", "user-b", "user-c"):
                lab.export_fixture(name)
            for person in ("a", "b", "c"):
                lab.export_fixture(lab.owner(person))
            site = lab.knowledge_demo() if knowledge else None
            if args.support:
                from tests.lab import support_lab
                site = support_lab.prepare(lab, port)
            print(f"Open http://127.0.0.1:{port}/console/", flush=True)
            print(f"One-hour synthetic tokens: {lab.root}/{{route-a,cache-b,review-c,isolated}}")
            print(f"CLI login proofs only: {lab.root}/{{user-a,user-b,user-c}}")
            print(f"Owner confirmations only: {lab.root}/{{owner-a,owner-b,owner-c}}")
            print("Ctrl+C stops the sandbox and removes its temporary data.", flush=True)
            while worker.poll() is None:
                if site and site.poll() is not None:
                    raise RuntimeError("Internal ingest process stopped")
                try:
                    proxy.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    continue
                raise RuntimeError("Proxy stopped")
            raise RuntimeError("Notification worker stopped")
    except KeyboardInterrupt:
        pass


if __name__ == "__main__":
    main()
