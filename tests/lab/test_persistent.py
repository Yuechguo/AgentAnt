"""Run the forward-only installer against private, throwaway PostgreSQL 16 clusters."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import ExitStack, closing
from http.client import HTTPSConnection
import json
import os
from pathlib import Path
import pwd
import shutil
import socket
import ssl
import subprocess
import tempfile
import unittest
from urllib.parse import quote

from compose_smoke import GROUP, after_restart, first_start
from loopback import request, wait_for
from sandbox import BIN, ROOT, Lab, clean_env, stop_process


class PersistentCluster:
    group_key = False

    def setUp(self):
        self.root = Path(self.enterContext(tempfile.TemporaryDirectory(prefix="aa-pg-")))
        self.env = {**clean_env(self.root), "PGHOST": str(self.root), "AGENTANT_PG_SOCKET": str(self.root)}
        self.addCleanup(self.stop)
        self.init_cluster("pgdata")

    def init_cluster(self, name):
        self.data = data = self.root / name
        self.program("initdb", "-D", data, "-U", "postgres", "--auth-local=peer",
                     "--auth-host=reject", "--locale=C", "--encoding=UTF8")
        # The native test has one OS user. Real Compose uses three distinct
        # kernel UIDs and peer without a map; compose_smoke checks that boundary.
        user = pwd.getpwuid(os.getuid()).pw_name
        self.assertRegex(user, r"^[\w.@-]+$")
        (data / "pg_ident.conf").write_text("".join(
            f'test "{user}" {role}\n' for role in ("postgres", "ant_proxy", "ant_worker")))
        (data / "pg_hba.conf").write_text("local all all peer map=test\n")
        self.ctl = ["pg_ctl", "-w", "-t", "15", "-D", data]
        self.start()
        self.sql("CREATE DATABASE agentant", "postgres")

    def program(self, *args, ok=True, body="", **env):
        p = subprocess.run(args, cwd=ROOT, env={**self.env, **env}, text=True, timeout=40,
                           capture_output=True, input=body)
        self.assertEqual(p.returncode == 0, ok, f"{args[0]}: {p.stderr[:500]}")
        return p.stdout.strip()

    def start(self):
        self.program(*self.ctl, "-l", self.root / "pg.log", "-o",
                     f"-k {self.root} -p 5432 -c listen_addresses='' -c unix_socket_permissions=0770",
                     "start")

    def stop(self):
        if (self.data / "postmaster.pid").exists():
            self.program(*self.ctl, "-m", "fast", "stop")

    def sql(self, statement, db="agentant"):
        return self.program("psql", "-XqAtw", "-v", "ON_ERROR_STOP=1", "-h", self.root,
                            "-U", "postgres", "-d", db, "-c", statement)

    def migrate(self, mode="local", **kwargs):
        return self.program(BIN / "ant-migrate", AGENTANT_DEPLOYMENT=mode, **kwargs)

    def check_listener_grants(self, *, intranet):
        # A fresh installation applies grants after the schema. An existing
        # deployment already has its 0022 ACL when the function is replaced.
        probe = """SELECT has_function_privilege('ant_proxy',oid,'EXECUTE'),
                          has_function_privilege('ant_worker',oid,'EXECUTE')
                   FROM pg_proc WHERE oid='public.allow_device_listener(bytea,uuid,text,text,text,integer)'::regprocedure;"""
        down, up = [(ROOT / "db/migrations" / f"0023_listener_login.{direction}.sql").read_text()
                    for direction in ("down", "up")]
        expected = "t|f" if intranet else "f|f"
        self.assertEqual(self.sql(f"BEGIN;\n{probe}\n{down}\n{probe}\n{up}\n{probe}\nROLLBACK;").splitlines(),
                         [expected] * 3)

    def ticket(self, kind, agent, **kwargs):
        return self.program("sh", "deploy/compose/agentant-local", kind, agent, **kwargs)

    def db_url(self, role="ant_proxy"):
        return f"postgresql://{role}@localhost/agentant?host={quote(str(self.root), safe='')}&sslmode=disable"

    def services(self, stack, *, sso=None, intranet=None, http_ip="127.0.0.1"):
        lab = Lab(self.root, stack)
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            public = sock.getsockname()[1]
        options = {"AGENTANT_SSO_CONFIG": str(sso)} if sso else {}
        if intranet == "http":
            options["AGENTANT_INTRANET_HTTP_ORIGIN"] = f"http://{http_ip}:{public}"
        elif intranet == "https":
            options["AGENTANT_INTRANET_ORIGIN"] = f"https://localhost:{public}"
        if self.group_key:
            options["AGENTANT_GROUP_KEY_JOIN"] = "1"
        _, port = lab.proxy(AGENTANT_DATABASE_URL=self.db_url(), **options)
        lab.process("ant-worker", "ant_worker", AGENTANT_DATABASE_URL=self.db_url("ant_worker"))
        if not shutil.which("nginx"):
            return port
        # Use the shipped configuration, binding only ephemeral loopback
        # ports and placing all nginx temp files in this test's directory.
        folder = ROOT / "deploy/compose"
        if intranet == "http":
            vhost = (folder / "intranet-http.conf").read_text().replace(
                "listen 8080", f"listen 127.0.0.1:{public}")
        elif intranet == "https":
            vhost = (folder.parent / "agentant-intranet.nginx.conf").read_text()
            vhost = vhost.replace("listen 8443", f"listen 127.0.0.1:{public}").replace(
                "agentant.example.internal:443", f"localhost:{public}").replace(
                "agentant.example.internal", "localhost").replace("192.0.2.0/24", "127.0.0.1/32").replace(
                "/etc/agentant/tls", str(self.root))
        elif sso:
            vhost = (folder.parent / "agentant-tls.nginx.conf").read_text()
            vhost = vhost.replace("192.0.2.10:443", f"127.0.0.1:{public}").replace(
                "agentant.example.internal", "localhost").replace("/etc/agentant/tls", str(self.root))
        else:
            vhost = (folder / "local.conf").read_text().replace("listen 8080", f"listen 127.0.0.1:{public}")
        if intranet:
            for fragment in ("limits.conf", "routes.conf"):
                vhost = vhost.replace(f"include /etc/nginx/agentant-intranet/{fragment};",
                                      (folder / "intranet" / fragment).read_text())
        vhost = vhost.replace("127.0.0.1:8787", f"127.0.0.1:{port}")
        config = (folder / "nginx.conf").read_text().replace(
            "/tmp/", str(self.root) + "/").replace("include /etc/nginx/agentant.conf;", vhost)
        path = self.root / "nginx.conf"
        path.write_text(config)
        nginx = subprocess.Popen(["nginx", "-e", "stderr", "-c", path, "-g", "daemon off;"],
                                 env=self.env, stderr=lab.log)
        stack.callback(stop_process, nginx)
        wait_for(lambda: nginx.poll() is not None or (self.root / "nginx.pid").exists(), "nginx startup")
        self.assertIsNone(nginx.poll())
        return public


class Persistent(PersistentCluster, unittest.TestCase):
    def test_repeat_upgrade_preserves_mail_and_does_not_reenable_bindings(self):
        with ThreadPoolExecutor(2) as pool:
            list(pool.map(self.migrate, ("local", "local")))
        self.assertEqual(self.sql("SELECT count(*) FROM current_bindings"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM login_proofs"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM sessions"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM pg_roles WHERE rolname LIKE 'ant\\_%' "
                                  "AND (rolsuper OR rolbypassrls OR rolcreatedb OR rolcreaterole)"), "0")
        self.assertEqual(self.sql("SELECT has_table_privilege('ant_worker','messages','SELECT')"), "f")
        self.check_listener_grants(intranet=False)
        self.assertEqual(self.sql("SELECT count(*) FROM pg_roles WHERE rolname IN "
                                  "('ant_ingest','ant_jobs') AND rolcanlogin"), "0")
        with ExitStack() as stack:
            state = first_start(self.services(stack), self.ticket)
            wait_for(lambda: self.sql("SELECT count(*) FROM event_outbox WHERE hinted_at IS NULL") == "0",
                     "Worker did not process the delivery")
        self.stop()
        self.start()
        self.migrate("enterprise", ok=False)
        self.migrate()
        with ExitStack() as stack:
            after_restart(self.services(stack), *state)
        self.sql("UPDATE group_agents SET active=false WHERE agent_id='teams-agent'")
        self.migrate()
        self.assertEqual(self.ticket("session", "teams-agent", ok=False), "")
        self.assertEqual(self.sql("SELECT count(*) FROM current_bindings"), "1")

    def test_cli_delivery_and_logout_survive_restore_to_fresh_cluster(self):
        self.migrate()
        with ExitStack() as stack:
            origin = f"http://127.0.0.1:{self.services(stack)}"

            def cli(role, *args, body=""):
                return json.loads(self.program(BIN / "agentant", *args, HOME=str(self.root / role),
                                               AGENTANT_URL=origin, body=body))

            for role in ("fde", "teams-agent"):
                home = self.root / role
                home.mkdir(mode=0o700)
                proof = home / "proof"
                proof.touch(mode=0o600)
                proof.write_text(self.ticket("proof", role) + "\n")
                cli(role, "login", "--device", f"desk-{role}", "--proof-file", proof)
                cli(role, "init", "--group", "fde-demo", "--agent", role)
                cli(role, "doctor")
            sent = cli("fde", "ask", "teams-agent", "--input", "-", "--key", "demo-101",
                       body="请确认 DEMO-101 的当前状态。")
            self.assertEqual(cli("teams-agent", "pending")["deliveries"][0]["message_id"], sent["message_id"])
            cli("fde", "logout")
            cli("teams-agent", "logout")

        dump = self.root / "agentant.dump"
        self.program("pg_dump", "-U", "postgres", "-d", "agentant", "-Fc", "-f", dump)
        self.program("pg_restore", "-l", dump)
        self.stop()
        self.init_cluster("restored")
        self.migrate()  # Roles are cluster-wide, not part of pg_dump.
        self.program("pg_restore", "-U", "postgres", "-d", "agentant", "--exit-on-error",
                     "--single-transaction", "--clean", "--if-exists", "--no-owner", dump)
        self.migrate()
        self.assertEqual(self.sql("SELECT count(*) FROM owner_logins WHERE revoked_at IS NOT NULL"), "2")
        self.assertEqual(self.sql("SELECT count(*) FROM current_sessions"), "0")
        with ExitStack() as stack:
            _, inbox = request(self.services(stack), self.ticket("session", "teams-agent"), GROUP + "/inbox")
            self.assertEqual([d["message_id"] for d in inbox["deliveries"]], [sent["message_id"]])

    def test_enterprise_has_no_local_issuer_and_rejects_mixed_modes_and_drift(self):
        self.migrate("enterprise")
        self.assertEqual(self.sql("SELECT count(*) FROM people"), "0")
        self.check_listener_grants(intranet=False)
        self.migrate("local", ok=False)
        self.assertEqual(self.ticket("proof", "fde", ok=False), "")
        self.sql("UPDATE _agentant_grants SET checksum=decode('ff','hex') WHERE version=1")
        self.migrate("enterprise", ok=False)

    @unittest.skipUnless(shutil.which("nginx"), "real enterprise gateway requires nginx")
    def test_enterprise_gateway_exchanges_a_synthetic_token_without_exposing_local_routes(self):
        from test_federation import issuer

        self.migrate("enterprise")
        provider = self.enterContext(issuer(self.root))
        sso = self.root / "sso.json"
        sso.touch(mode=0o600)
        sso.write_text(json.dumps(provider.config))
        self.sql(f"""INSERT INTO people(workspace_id,owner_id) VALUES ('trial','pilot');
            INSERT INTO federated_subjects(issuer,subject_hash,workspace_id,owner_id)
            VALUES ('{provider.config["issuer"]}',sha256(convert_to('stable-123','UTF8')),'trial','pilot')""")
        cert = self.root / "fullchain.pem"
        self.program("openssl", "req", "-x509", "-nodes", "-days", "1", "-newkey", "ec",
                     "-pkeyopt", "ec_paramgen_curve:P-256", "-subj", "/CN=localhost",
                     "-addext", "subjectAltName=DNS:localhost", "-keyout", self.root / "server.key",
                     "-out", cert)
        with ExitStack() as stack:
            port = self.services(stack, sso=sso)
            context = ssl.create_default_context(cafile=cert)
            with closing(HTTPSConnection("localhost", port, context=context, timeout=10)) as conn:
                for path in ("/readyz", "/console/install/", "/model/v1/", "/ingest/v1/"):
                    conn.request("GET", path)
                    with conn.getresponse() as reply:
                        self.assertEqual(reply.status, 404)
                        reply.read()
                headers = {"Authorization": "Bearer " + provider.access, "Content-Type": "application/json",
                           "Idempotency-Key": "trial-login"}
                conn.request("POST", "/ant/v1/logins", json.dumps({"device_id": "desk"}), headers)
                with conn.getresponse() as reply:
                    self.assertEqual(reply.status, 201)
                    self.assertEqual(json.loads(reply.read())["owner_id"], "pilot")

    def test_partial_bootstrap_rolls_back_and_existing_unmarked_data_is_not_adopted(self):
        self.sql("CREATE ROLE ant_worker")
        self.migrate(ok=False)
        self.assertEqual(self.sql("SELECT count(*) FROM pg_tables WHERE schemaname='public'"), "0")
        self.sql("DROP ROLE ant_worker; CREATE TABLE unrelated (id int)")
        self.migrate(ok=False)
        self.assertEqual(self.sql("SELECT tablename FROM pg_tables WHERE schemaname='public'"), "unrelated")
