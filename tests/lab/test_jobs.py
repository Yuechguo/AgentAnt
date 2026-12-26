"""D29: independent Rust processes against a private, disposable PG16 socket."""

from concurrent.futures import ThreadPoolExecutor
from hashlib import sha256
import json
import selectors
import subprocess
import threading
import unittest
from uuid import uuid4

from sandbox import BIN, disposable


def digest(text):
    return sha256(text.encode("utf-8")).hexdigest()


def put(lease, number, text):
    return dict(op="put", lease=lease, batch_no=number, digest=digest(text), content=text)


def complete(lease, parts=()):
    return dict(op="complete", lease=lease, batch_count=len(parts),
                manifest_digest=digest("".join(map(digest, parts))))


def publish(claim):
    return dict(op="publish", lease=claim["lease"], resource_id=claim["resource_id"])


class Jobs(unittest.TestCase):
    def setUp(self):
        self.lab = self.enterContext(disposable())
        self.sql = self.lab.sql
        self.env = {**self.lab.env, "ANTCOLONY_LAB_SOCKET": str(self.lab.root)}
        self.client = [BIN / "examples/lab_jobs"]

    def send(self, command):
        response = subprocess.run(self.client, input=json.dumps(command) + "\n", env=self.env,
                                  capture_output=True, text=True, timeout=10, check=True)
        return json.loads(response.stdout)

    def ok(self, op, **data):
        reply = self.send(dict(op=op, **data))
        self.assertEqual(set(reply), {"ok"}, (op, reply))
        return reply["ok"]

    def reject(self, code, op, **data):
        self.assertEqual(self.send(dict(op=op, **data)), {"error": code}, op)

    def race(self, *commands):
        start = threading.Barrier(len(commands))

        def run(command):
            start.wait(timeout=5)
            return self.send(command)

        with ThreadPoolExecutor(max_workers=len(commands)) as pool:
            return list(pool.map(run, commands))

    def enqueue(self, parts=()):
        run_id = str(uuid4())
        self.ok("enqueue", run_id=run_id, digests=list(map(digest, parts)))
        return run_id

    def claim(self, phase="upload", holder=None):
        return self.ok("claim", phase=phase, holder=holder or str(uuid4()))

    def index_job(self):
        self.enqueue()
        self.ok(**complete(self.claim()["lease"]))
        return self.claim("index")

    def expire(self, run_id):
        # Shift only the deadline. Eligibility, budget and epoch changes belong
        # to the real scheduler, not a Python model or the worker's clock.
        self.sql(f"""UPDATE job_runs SET lease_until=clock_timestamp()-interval '1 second'
                     WHERE run_id='{run_id}'""")

    def test_kill_and_resume_only_holes_with_same_holder(self):
        parts = ("synthetic-first", "缺批次", "synthetic-third")
        run_id = self.enqueue(parts)
        holder = str(uuid4())
        with subprocess.Popen(self.client, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                              stderr=self.lab.log, text=True, env=self.env) as worker:
            def rpc(command):
                worker.stdin.write(json.dumps(command) + "\n")
                worker.stdin.flush()
                with selectors.DefaultSelector() as ready:
                    ready.register(worker.stdout, selectors.EVENT_READ)
                    self.assertTrue(ready.select(8), "No acknowledgement")
                return json.loads(worker.stdout.readline())

            try:
                first = rpc(dict(op="claim", phase="upload", holder=holder))["ok"]
                old = first["lease"]
                for n in (2, 0):
                    self.assertIn("ok", rpc(put(old, n, parts[n])))
                self.assertEqual(rpc(complete(old, parts)), {"error": "incomplete"})
                # A rejected operation on an idle, still-open client must not
                # leave the run locked until that client sends another line.
                self.assertGreater(self.ok("renew", lease=old)["expires_at_us"],
                                   first["expires_at_us"])
            finally:
                worker.kill()
                worker.wait(timeout=5)

        self.assertIsNone(self.claim())
        progress = self.ok("progress", run_id=run_id)
        self.assertEqual(progress["missing"], [1])
        self.assertEqual(progress["received"], [{"batch_no": n, "digest": digest(parts[n])}
                                                 for n in (0, 2)])
        self.expire(run_id)
        self.reject("stale_lease", "renew", lease=old)
        self.reject("stale_lease", **put(old, 1, parts[1]))
        second = self.claim(holder=holder)
        current = second["lease"]
        self.assertEqual(current["lease_epoch"], old["lease_epoch"] + 1)
        self.assertEqual(second["progress"]["missing"], [1])
        self.assertEqual(second["progress"]["received"], progress["received"])
        for invalid in (old, {**current, "holder": str(uuid4())}):
            self.reject("stale_lease", "renew", lease=invalid)
            self.reject("stale_lease", **put(invalid, 0, parts[0]))
            self.reject("stale_lease", **put(invalid, 1, parts[1]))
            self.reject("stale_lease", **complete(invalid, parts))
            self.reject("stale_lease", "fail", lease=invalid, category="source_unavailable")
        for n in second["progress"]["missing"]:
            self.ok(**put(current, n, parts[n]))
        self.ok(**complete(current, parts))
        self.assertEqual(self.sql("SELECT batch_no,received_epoch FROM job_batches ORDER BY 1"),
                         "0|1\n1|2\n2|1")
        self.assertEqual(self.sql("SELECT outcome FROM job_attempts ORDER BY lease_epoch"),
                         "lease_expired\nstaged")
        self.assertIsNone(self.ok("progress", run_id=run_id)["result_id"])

    def test_duplicate_content_digest_and_manifest_conflicts(self):
        parts = ("synthetic-only",)
        run_id = self.enqueue(parts)
        self.reject("conflict", "enqueue", run_id=run_id, digests=[digest("changed")])
        self.reject("invalid", "enqueue", run_id=str(uuid4()), digests=["A" * 64])
        self.reject("invalid", "enqueue", run_id=str(uuid4()), digests=[digest("x")] * 129)
        lease = self.claim()["lease"]
        batch = put(lease, 0, parts[0])
        self.reject("invalid", **{**batch, "batch_no": 1})
        self.reject("invalid", **{**batch, "batch_no": -1})
        self.reject("invalid", **{**batch, "content": "x" * (256 * 1024 + 1)})
        self.reject("conflict", **{**batch, "content": "tampered"})
        self.reject("conflict", **put(lease, 0, "wrong-slot-content"))
        self.assertEqual(self.ok("progress", run_id=run_id)["missing"], [0])
        receipt = self.ok(**batch)
        self.assertEqual(receipt, {"batch_no": 0, "digest": digest(parts[0])})
        self.assertEqual(self.ok(**batch), receipt)
        self.expire(run_id)
        lease = self.claim()["lease"]
        batch = put(lease, 0, parts[0])
        self.assertEqual(self.ok(**batch), receipt)
        self.assertEqual(self.sql("SELECT received_epoch FROM job_batches"), "1")
        self.reject("conflict", **{**batch, "digest": digest("different")})
        self.reject("conflict", **{**batch, "content": "different"})
        done = complete(lease, parts)
        self.reject("conflict", **{**done, "batch_count": 0})
        self.reject("conflict", **{**done, "manifest_digest": digest("other")})
        self.ok(**done)
        self.reject("conflict", **{**done, "manifest_digest": digest("other")})
        self.reject("stale_lease", **batch)
        self.assertNotIn(parts[0], self.sql("SELECT row_to_json(b) FROM job_batches b"))

    def test_concurrent_claim_stage_publish_and_transaction_faults(self):
        parts = ("synthetic",)
        run_id = str(uuid4())
        enqueue = dict(op="enqueue", run_id=run_id, digests=list(map(digest, parts)))
        created = self.race(enqueue, enqueue)
        self.assertEqual(created[0], created[1])
        self.assertEqual(created[0]["ok"]["state"], "queued")

        def only_winner(phase):
            replies = self.race(*(dict(op="claim", holder=str(uuid4()), phase=phase) for _ in range(6)))
            self.assertEqual(replies.count({"ok": None}), 5)
            return next(r["ok"] for r in replies if r["ok"])

        upload = only_winner("upload")["lease"]
        batch = put(upload, 0, parts[0])
        self.assertEqual(self.race(batch, batch),
                         [{"ok": {"batch_no": 0, "digest": digest(parts[0])}}] * 2)
        done = complete(upload, parts)
        self.assertEqual(self.race(done, done), [{"ok": {"staged": True}}] * 2)
        self.sql("""
            CREATE FUNCTION interrupt_job() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN RAISE EXCEPTION 'synthetic rollback'; END; $$;
            CREATE TRIGGER crash BEFORE INSERT ON job_resources
                FOR EACH ROW EXECUTE FUNCTION interrupt_job();
        """)
        self.reject("unavailable", "claim", phase="index", holder=str(uuid4()))
        self.assertEqual(self.sql("SELECT state,lease_epoch,attempts FROM job_runs"), "staged|1|0")
        self.assertEqual(self.sql("SELECT count(*) FROM job_attempts"), "1")
        self.sql("""
            DROP TRIGGER crash ON job_resources;
            CREATE TRIGGER crash BEFORE INSERT ON job_results
                FOR EACH ROW EXECUTE FUNCTION interrupt_job();
        """)
        winner = only_winner("index")
        callback = publish(winner)
        self.reject("unavailable", **callback)
        self.assertEqual(self.sql("SELECT state FROM job_runs"), "indexing")
        self.assertEqual(self.sql("SELECT count(*) FROM job_results"), "0")
        self.assertEqual(self.sql("SELECT count(*) FROM job_attempts WHERE outcome IS NULL"), "1")
        self.sql("DROP TRIGGER crash ON job_results")
        self.assertEqual(self.race(callback, callback), [{"ok": {"result_id": winner["resource_id"]}}] * 2)
        self.assertEqual(self.ok(**done), {"staged": True})  # lost upload acknowledgement
        self.reject("conflict", **{**callback, "resource_id": str(uuid4())})
        self.reject("terminal", "cancel", run_id=run_id)
        self.assertIsNone(self.claim("index"))
        self.assertEqual(self.sql("SELECT count(*) FROM job_results"), "1")
        self.assertEqual(self.sql("SELECT count(*) FROM job_attempts"), "2")
        self.assertEqual(self.ok("progress", run_id=run_id)["result_id"], winner["resource_id"])

    def test_transient_backoff_jitter_and_retry_limits(self):
        run_id = self.enqueue()
        for n in (1, 2, 3):
            lease = self.claim()["lease"]
            self.ok("fail", lease=lease, category="source_unavailable")
            self.assertIsNone(self.claim())
            status = self.ok("progress", run_id=run_id)
            self.assertEqual((status["attempts"], status["last_failure"]), (n, "source_unavailable"))
            if n < 3:
                self.assertEqual(status["state"], "queued")
                self.assertIsNotNone(status["retry_at_us"])
                delay = float(self.sql("""SELECT extract(epoch FROM ready_at-finished_at)
                                          FROM job_runs JOIN job_attempts USING(run_id,lease_epoch)"""))
                base = 5 * 2 ** (n - 1)
                self.assertTrue(base - 0.25 <= delay <= base * 1.25, delay)
                self.sql("UPDATE job_runs SET ready_at=clock_timestamp()-interval '1 second'")
        self.assertEqual(status["state"], "failed")
        self.assertIsNone(status["retry_at_us"])
        self.sql("UPDATE job_runs SET ready_at=clock_timestamp()-interval '1 hour'")
        self.assertIsNone(self.claim())
        crashed = self.enqueue()
        for n in (1, 2, 3):
            self.assertEqual(self.claim()["lease"]["lease_epoch"], n)
            self.expire(crashed)
        self.assertIsNone(self.claim())
        status = self.ok("progress", run_id=crashed)
        self.assertEqual((status["state"], status["last_failure"]), ("failed", "lease_expired"))

    def test_non_retryable_and_uncertain_outcomes(self):
        for category in ("permission_denied", "revision_changed", "integrity", "invalid_input"):
            run_id = self.enqueue()
            lease = self.claim()["lease"]
            self.ok("fail", lease=lease, category=category)
            status = self.ok("progress", run_id=run_id)
            self.assertEqual((status["state"], status["last_failure"]), ("failed", category))
            self.assertIsNone(self.claim())
            self.reject("stale_lease", **complete(lease))
        index = self.index_job()
        self.ok("fail", lease=index["lease"], category="outcome_unknown")
        run_id = index["lease"]["run_id"]
        self.assertEqual(self.ok("progress", run_id=run_id)["state"], "needs_review")
        self.reject("stale_lease", **publish(index))
        self.reject("terminal", "cancel", run_id=run_id)
        self.assertIsNone(self.claim("index"))
        self.assertEqual(self.ok("reconcile"), [])
        self.assertEqual(self.sql("SELECT resource_id FROM job_resources"), index["resource_id"])

    def test_index_lease_retry_orphans_and_retention(self):
        first = self.index_job()
        run_id = first["lease"]["run_id"]
        self.assertEqual(self.ok("reconcile"), [])  # live
        self.assertIsNone(self.ok("progress", run_id=run_id)["result_id"])
        self.sql("UPDATE job_resources SET retain_until=clock_timestamp()+interval '1 hour'")
        self.expire(run_id)
        self.reject("stale_lease", **publish(first))
        next_index = self.claim("index", holder=first["lease"]["holder"])
        self.assertNotEqual(first["resource_id"], next_index["resource_id"])
        self.reject("stale_lease", **publish(first))
        self.reject("conflict", **{**publish(next_index), "resource_id": first["resource_id"]})
        self.assertEqual(self.ok("reconcile"), [])  # history hold + live
        self.ok("fail", lease=next_index["lease"], category="source_unavailable")
        self.assertIsNone(self.claim("index"))
        self.assertIsNone(self.claim("upload"))
        self.sql("UPDATE job_runs SET ready_at=clock_timestamp()-interval '1 second'")
        last = self.claim("index")
        self.assertEqual(last["progress"]["attempts"], 3)
        self.assertEqual(self.ok("reconcile"), [next_index["resource_id"]])
        self.ok(**publish(last))
        self.sql("UPDATE job_resources SET retain_until=clock_timestamp()-interval '1 second'")
        self.assertEqual(self.ok("reconcile"), [first["resource_id"]])
        self.assertEqual(self.ok("reconcile"), [])
        self.reject("stale_lease", **publish(next_index))
        self.assertEqual(self.sql("SELECT resource_id FROM job_resources"), last["resource_id"])

    def test_cancellation_and_callback_serialize(self):
        queued = self.enqueue()
        self.ok("cancel", run_id=queued)
        self.assertIsNone(self.claim())
        active = self.enqueue()
        lease = self.claim()["lease"]
        self.ok("cancel", run_id=active)
        self.reject("stale_lease", "renew", lease=lease)
        self.reject("stale_lease", **complete(lease))
        staged = self.enqueue()
        lease = self.claim()["lease"]
        self.ok(**complete(lease))
        self.ok("cancel", run_id=staged)
        self.reject("stale_lease", **complete(lease))
        self.assertIsNone(self.claim("index"))
        index = self.index_job()
        for _ in range(2):
            self.ok("cancel", run_id=index["lease"]["run_id"])
        self.reject("stale_lease", **publish(index))
        self.assertEqual(self.ok("reconcile"), [index["resource_id"]])
        self.assertEqual(self.sql("SELECT count(*) FROM job_results"), "0")

        index = self.index_job()
        run_id = index["lease"]["run_id"]
        results = self.race(dict(op="cancel", run_id=run_id), publish(index))
        status = self.ok("progress", run_id=run_id)
        if status["state"] == "cancelled":
            self.assertEqual(results, [{"ok": None}, {"error": "stale_lease"}])
            self.assertIsNone(status["result_id"])
            self.assertEqual(self.ok("reconcile"), [index["resource_id"]])
        else:
            self.assertEqual(status["state"], "published")
            self.assertEqual(results, [{"error": "terminal"}, {"ok": {"result_id": index["resource_id"]}}])
            self.assertEqual(self.ok("reconcile"), [])

    def test_isolated_role_and_socket(self):
        self.assertEqual(self.sql("""
            SELECT has_column_privilege('ant_jobs','sessions','token_hash','SELECT'),
                   has_column_privilege('ant_jobs','messages','body','SELECT'),
                   has_table_privilege('ant_jobs','event_outbox','SELECT'),
                   has_column_privilege('ant_jobs','job_batches','digest','UPDATE'),
                   has_column_privilege('ant_jobs','job_resources','retain_until','UPDATE'),
                   has_table_privilege('ant_jobs','job_results','DELETE'),
                   has_table_privilege('ant_proxy','job_runs','SELECT'),
                   has_table_privilege('ant_worker','job_resources','SELECT');
        """), "f|f|f|f|f|f|f|f")
        bad_env = {**self.env, "ANTCOLONY_LAB_SOCKET": str(self.lab.root / "data")}
        bad = subprocess.run(self.client, env=bad_env, input='{"op":"reconcile"}\n',
                             capture_output=True, text=True, timeout=5)
        self.assertNotEqual(bad.returncode, 0)
        self.assertIn("disposable sandbox", bad.stderr)
