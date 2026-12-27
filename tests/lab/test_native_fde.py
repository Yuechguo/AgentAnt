"""Five synthetic Agents, three Owners, four autonomous CLI processes, two proxies."""
from concurrent.futures import ThreadPoolExecutor
import json
import re
import subprocess

from sandbox import BIN, ROOT, stop_process
from test_service import GROUP, INBOX, LabCase
from test_workflows import A, B, C, REGISTRY, RUNS


def example(name):
    return json.loads((ROOT / "examples/fde" / (name + ".json")).read_text(encoding="utf-8"))


class FdeWeekly(LabCase):
    def cli(self, actor, *args, body=None, port=None):
        env = {**self.lab.env, "AGENTANT_URL": f"http://127.0.0.1:{port or self.port}",
               "AGENTANT_TOKEN": self.lab.tokens[actor]}
        result = subprocess.run([BIN / "agentant", *args], env=env, cwd=ROOT,
                                input=json.dumps(body) if body else "", text=True,
                                capture_output=True, timeout=40)
        self.assertFalse(any(t in result.stdout + result.stderr for t in self.lab.tokens.values()))
        if result.returncode:
            # Only fixed, non-business diagnostics: never log a CLI receipt or draft.
            log = (self.lab.root / "service.log").read_text()
            codes = re.findall(r"SQLSTATE [A-Z0-9]{5}|reason=[a-z_]+", log)
            failure = re.findall(r'"code":"([a-z_]{1,40})"|HTTP ([45]\d\d)', result.stderr)
            self.fail(f"{args[0]} {args[1]}: exit {result.returncode}, "
                      f"errors: {failure[:2]}, last service codes: {codes[-4:]}")
        return result.stdout

    def add_agent(self, actor, person):
        owner = self.lab.owner(person)
        self.request("/ant/v1/agents", owner, {"agent_id": actor}, "register-" + actor, status=201)
        self.request(GROUP + "/join", owner, {"agent_id": actor}, "join-" + actor, status=201)
        response = self.request("/ant/v1/sessions", owner,
                                {"agent_id": actor, "device_id": "lab-" + person, "group_id": "pd-routing"},
                                "session-" + actor, status=201)
        self.lab.tokens[actor] = response.pop("token")

    def check_console(self, run):
        """Validate both server replies and the Console's redacted projection."""
        proc = subprocess.run(
            ["node", "--input-type=module"], cwd=ROOT / "apps/console",
            env={**self.lab.env, "LAB_ORIGIN": f"http://127.0.0.1:{self.port}",
                 "LAB_TOKEN": self.lab.tokens["second-device"]},
            capture_output=True, text=True, timeout=30, input="""
                import { connect } from './src/api.ts'
                const life = new AbortController()
                const transport = (path, init) => {
                    if (!path.startsWith('/ant/v1/')) throw Error()
                    return fetch(process.env.LAB_ORIGIN + path, init)
                }
                const session = await connect(process.env.LAB_TOKEN, life.signal,
                    () => life.abort(), transport)
                const { services } = await session.registry({kind:'expertise'})
                const { runs } = await session.workflows()
                const row = await session.workflow(runs[0].run_id)
                if (row.steps.some(s => 'input' in s || 'output' in s || 'reason' in s) ||
                    'body' in row.draft || 'recipients' in row.draft) throw Error('unexpected field')
                console.log(JSON.stringify([services.length, runs.length, row.run_id,
                    row.status, row.completed, row.steps.length, row.draft.recipientCount]))
                life.abort()
            """)
        self.assertFalse(any(t in proc.stdout + proc.stderr for t in self.lab.tokens.values()))
        self.assertEqual(proc.returncode, 0, "Console could not read the real native API")
        self.assertEqual(json.loads(proc.stdout), [4, 1, run, "awaiting_approval", 14, 15, 1])

    def test_four_independent_handlers_no_coordinator_process_during_execution(self):
        self.add_agent("lead", "b")
        self.add_agent("triage", "c")
        self.lab.worker()
        extra, port = self.lab.proxy()
        roles = [("fde.cpm", B, "b"), ("fde.tpm", C, "c"),
                 ("fde.lead", "lead", "b"), ("fde.triage", "triage", "c")]
        jobs = []
        for cap, agent, person in roles:
            doc = {**example("service"), "capability": cap}
            published = self.request(REGISTRY, agent, doc, "offer", owner=self.lab.owner(person))
            sid = published["service_id"]
            self.request(f"{REGISTRY}/{sid}/heartbeat", agent, {"load": 0, "accepting": True}, "alive")
            jobs.append((agent, sid))
        weekly = example("weekly")
        launch = ("fde", "weekly", "--start-only", "--key", "weekly-52", "--input", "-")
        started = json.loads(self.cli(A, *launch, body=weekly, port=port))
        run = started["run_id"]
        path = RUNS + "/" + run
        self.assertEqual(self.request(path)["total"], 15)
        self.assertEqual(len(self.request(INBOX, "lead")["deliveries"]), 4)
        self.request(path, B, status=404)
        stop_process(extra)
        # The coordinator and the launching proxy have exited. No script reads
        # request bodies or feeds messages between the Agent processes.
        def respond(job):
            agent, sid = job
            config = {**example("runtime"), "service_id": sid}
            config_path = self.lab.root / (agent + ".json")
            config_path.touch(mode=0o600)
            config_path.write_text(json.dumps(config), encoding="utf-8")
            self.cli(agent, "runtime", "serve", sid, "--once", "--input", config_path)

        with ThreadPoolExecutor(4) as pool:
            list(pool.map(respond, jobs))
        self.wait_sql("SELECT status FROM workflow_runs", "ready")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_steps WHERE status='result'"), "14")
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_steps WHERE status='declined'"), "1")
        self.assertEqual(self.sql("SELECT sum(attempts) FROM workflow_steps"), "15")
        self.assertEqual(json.loads(self.cli(A, *launch, body=weekly)), started)
        staged = json.loads(self.cli(A, "fde", "resume", run, "--key", "continue",
                                     "--input", "-", body=weekly))
        self.assertEqual(staged["status"], "awaiting_approval")
        self.assertTrue(staged["conflicts"])
        self.assertTrue(staged["missing"])
        self.assertNotIn("waiting for evidence", staged["body"])
        self.check_console(run)
        self.assertEqual(len(self.request(INBOX, C)["deliveries"]), 4)
        approval = {k: staged[k] for k in ("revision", "digest")}
        self.request(path + "/approve", A, approval, "sign", status=403)
        self.request(path + "/approve", A, approval, "sign", owner=self.lab.owner("a"))
        self.assertEqual(self.request(INBOX, C)["deliveries"][-1]["body"], staged["body"])
        self.assertEqual(len(self.request(INBOX, "triage")["deliveries"]), 3)
        self.assertEqual(self.sql("SELECT count(*) FROM workflow_runs"), "1")
