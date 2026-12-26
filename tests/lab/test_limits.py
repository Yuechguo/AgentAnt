"""D33: disposable PG16, actual HTTP admission and independent proxy processes."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from threading import Barrier

import yaml

from sandbox import ROOT
from test_service import EVENTS, GROUP, INBOX, RESOLVE, SEND, SEND_TARGET, LabCase, message
from tests.isolation.oracle import Run, assert_transaction


SLOTS = "SELECT count(*) FROM request_slots"
ISOLATED = "/ant/v1/groups/isolated-lab/inbox"


class Limits(LabCase):
    def policy(self, *, rpm=120000, burst=4000, active=12, per_agent=8):
        self.sql(f"""
            INSERT INTO request_limits
                (lane, workspace_id, group_id, group_rpm, group_burst, group_active,
                 agent_rpm, agent_burst, agent_active)
            VALUES ('mail','lab','pd-routing',{rpm},{burst},{active},60000,2000,{per_agent});
        """)

    def limited(self, path, *args, **kwargs):
        error = self.request(path, *args, **kwargs, status=429)
        self.assertEqual(error["code"], "limited")
        self.assertTrue(error["retryable"])
        return error

    def hold(self, path, actor, data, key, port=None):
        # Send the headers, but hold the body until a second client has
        # observed admission. No sleep, database lock or test-only HTTP hook.
        payload = json.dumps(data).encode()
        conn = self.open_request(path, actor, key=key, method="POST", port=port,
                                 headers={"Content-Length": str(len(payload))})
        self.addCleanup(conn.close)
        return conn, payload

    def finish(self, held, status):
        conn, payload = held
        conn.send(payload)
        with conn.getresponse() as reply:
            self.assertEqual(reply.status, status)
            reply.read()
        conn.close()

    def test_device_switch_agent_and_group_rates_are_shared_but_scoped(self):
        _, other = self.lab.proxy()
        self.policy(rpm=1, burst=2)
        self.sql("""
            INSERT INTO request_agent_limits
            VALUES ('lab','pd-routing','route-a',1,'mail',1,1,1);
        """)
        self.request(SEND, data=message(), key="first", status=201)
        run = Run()
        key = run.marker("raw_report")
        letter = message(body=run.sample("private_message"))
        denied = self.limited(SEND, "second-device", letter, key, port=other,
                              headers={"X-Agent-Id": "cache-b", "X-Group-Id": "isolated-lab"})
        run.check("route-a", "log", denied)
        self.assertEqual(self.request(RESOLVE, "route-a", SEND_TARGET, key), {"status": "unknown"})
        assert_transaction(self.send_counts(), committed=True)
        # The rejected agent did not consume the group's second token.
        self.request(INBOX, "cache-b", port=other)
        self.limited(GROUP + "/members", "review-c")
        self.request(INBOX, "other-workspace")
        self.request(ISOLATED, "isolated", port=other)

        # Invalid and revoked credentials still reach the original auth logic.
        self.sql("""UPDATE sessions SET revoked_at=clock_timestamp()
                    WHERE workspace_id='lab' AND group_id='pd-routing' AND agent_id='review-c'""")
        self.request(INBOX, "review-c", status=401)
        self.request(INBOX, None, status=401)
        self.request("/ant/v1/me/groups", self.lab.owner("a"))
        self.sql("UPDATE request_limits SET group_active=0 WHERE lane IN ('control','knowledge')")
        with closing(self.open_request(EVENTS, "second-device", port=other)) as conn:
            with conn.getresponse() as stream:
                self.assertEqual(stream.status, 200)
                self.assertIn("text/event-stream", stream.getheader("Content-Type"))
                self.assertEqual(self.sql(SLOTS), "0")

        # Shift the fixture's refill timestamp only. The service still uses
        # the real DB clock and must replenish both buckets before dispatch.
        self.sql("""
            UPDATE request_group_buckets SET refilled_at=clock_timestamp()-interval '2 minutes'
             WHERE workspace_id='lab' AND group_id='pd-routing' AND lane='mail';
            UPDATE request_agent_buckets SET refilled_at=clock_timestamp()-interval '2 minutes'
             WHERE workspace_id='lab' AND group_id='pd-routing' AND lane='mail'
               AND agent_id='route-a' AND membership_epoch=1;
        """)
        self.request(SEND, "second-device", letter, key, port=other, status=201)
        self.assertEqual(set(self.send_counts().values()), {2})
        log = (self.lab.root / "service.log").read_text()
        self.assertTrue("ant_limit lane=mail signal=warning reason=agent_rate" in log)
        self.assertFalse(any(token in log for token in self.lab.tokens.values()))
        run.check("route-a", "log", log)
        for line in log.splitlines():
            if line.startswith("ant_limit "):
                self.assertFalse("route-a" in line or "pd-routing" in line)

    def test_concurrent_first_use_and_scaling_do_not_multiply_a_burst(self):
        _, other = self.lab.proxy()
        self.policy(rpm=1, burst=1)
        gate = Barrier(8)

        def race(i):
            gate.wait(timeout=10)
            port = other if i % 2 else self.port
            with closing(self.open_request(SEND, data=message(), key=f"race-{i}", port=port)) as conn:
                with conn.getresponse() as res:
                    body = json.loads(res.read())
                    if res.status == 429:
                        self.assertEqual(res.getheader("Retry-After"), "1")
                        self.assertEqual(res.getheader("Cache-Control"), "no-store")
                        self.assertEqual(body["request_id"], res.getheader("X-Request-Id"))
                        self.assertEqual(body["code"], "limited")
                    return res.status

        with ThreadPoolExecutor(max_workers=8) as pool:
            self.assertCountEqual(pool.map(race, range(8)), [201] + [429] * 7)
        assert_transaction(self.send_counts(), committed=True)
        _, third = self.lab.proxy()
        self.limited(INBOX, "cache-b", port=third)
        self.sql("""
            UPDATE request_limits SET group_active=0 WHERE workspace_id='lab' AND lane='mail';
            UPDATE request_group_buckets SET refilled_at=clock_timestamp()-interval '2 minutes';
        """)
        for port in (self.port, other, third):
            self.limited(INBOX, "cache-b", port=port)
        self.sql("UPDATE request_limits SET group_active=2 WHERE workspace_id='lab' AND lane='mail'")
        self.request(INBOX, "cache-b", port=third)
        self.limited(INBOX, "review-c", port=other)

    def test_concurrency_covers_slow_bodies_without_holding_db_transactions(self):
        _, other = self.lab.proxy()
        self.policy(active=2, per_agent=1)
        self.request("/healthz", None)  # warm the lab's contract validator before pausing clients
        a = self.hold(SEND, "route-a", message(), "slow-a")
        self.wait_sql(SLOTS, "1")
        self.limited(INBOX, "second-device", port=other)
        self.request(INBOX, "review-c", port=other)
        b = self.hold(SEND, "cache-b", message("route-a"), "slow-b", port=other)
        self.wait_sql(SLOTS, "2")
        self.limited(INBOX, "review-c")
        self.request(ISOLATED, "isolated")
        self.request(GROUP + "/sources")
        self.assertEqual(self.sql("""
            SELECT count(*) FROM pg_stat_activity
             WHERE usename='ant_proxy' AND state LIKE 'idle in transaction%';
        """), "0")
        self.finish(a, 201)
        self.request(INBOX, "second-device", port=other)
        self.finish(b, 201)
        self.assertEqual(self.sql(SLOTS), "0")
        self.assertEqual(set(self.send_counts().values()), {2})

    def test_knowledge_wait_is_bounded_and_does_not_queue_mail(self):
        self.request("/healthz", None)
        query = self.hold(GROUP + "/knowledge/search", "route-a", {"query": "synthetic"}, "slow")
        self.wait_sql(SLOTS + " WHERE lane='knowledge'", "1")
        self.limited(GROUP + "/sources", "cache-b")
        self.request(SEND, data=message(), key="mail", status=201)
        self.assertTrue("lane=knowledge signal=warning reason=queue_timeout" in
                        (self.lab.root / "service.log").read_text())
        self.finish(query, 200)
        self.request(GROUP + "/sources", "cache-b")
        self.assertEqual(self.sql(SLOTS), "0")

    def test_old_agent_policy_cannot_follow_reenrollment(self):
        self.sql("""
            INSERT INTO request_agent_limits
            VALUES ('lab','pd-routing','cache-b',1,'mail',10,10,0);
        """)
        self.limited(INBOX, "cache-b")
        self.sql("""
            UPDATE group_agents SET active=false
             WHERE workspace_id='lab' AND group_id='pd-routing' AND agent_id='cache-b';
            INSERT INTO group_agents (workspace_id,group_id,agent_id,membership_epoch,owner_id)
            VALUES ('lab','pd-routing','cache-b',2,'user-b');
        """)
        self.lab.session("rejoined", "cache-b", epoch=2)
        self.request(INBOX, "cache-b", status=401)
        self.request(INBOX, "rejoined")
        self.assertEqual(self.sql("SELECT membership_epoch FROM request_agent_buckets"), "2")

    def test_faults_preserve_transaction_errors_and_dropped_releases_expire(self):
        self.policy(active=1)
        self.sql("""
            CREATE FUNCTION skip_slot() RETURNS trigger LANGUAGE plpgsql AS
                $$ BEGIN RETURN NULL; END; $$;
            CREATE TRIGGER skip_slot BEFORE INSERT ON request_slots
                FOR EACH ROW EXECUTE FUNCTION skip_slot();
        """)
        self.request(SEND, data=message(), key="retry", status=503)
        self.assertEqual(self.sql("SELECT count(*) FROM request_group_buckets"), "0")
        self.sql("DROP TRIGGER skip_slot ON request_slots; REVOKE INSERT ON audit_events FROM ant_proxy")
        self.request(SEND, data=message(), key="retry", status=503)
        self.assertEqual(self.sql("SELECT count(*) FROM request_agent_buckets WHERE lane='mail'"), "1")
        self.assertEqual(self.sql(SLOTS), "0")
        assert_transaction(self.send_counts(), committed=False)
        self.assertEqual(self.request(RESOLVE, data=SEND_TARGET, key="retry"), {"status": "unknown"})

        # The handler commits. Even a failed release must preserve its 201.
        self.sql("""
            GRANT INSERT ON audit_events TO ant_proxy;
            CREATE FUNCTION stop_release() RETURNS trigger LANGUAGE plpgsql AS
                $$ BEGIN RAISE EXCEPTION 'synthetic release fault'; END; $$;
            CREATE TRIGGER stop_release BEFORE DELETE ON request_slots
                FOR EACH ROW EXECUTE FUNCTION stop_release();
        """)
        sent = self.request(SEND, data=message(), key="retry", status=201)
        self.limited(INBOX, "cache-b")
        self.sql("""
            DROP TRIGGER stop_release ON request_slots;
            UPDATE request_slots SET expires_at=clock_timestamp()-interval '1 second';
        """)
        self.assertEqual(self.request(SEND, "second-device", message(), "retry", status=201), sent)
        self.assertEqual(self.sql(SLOTS), "0")
        assert_transaction(self.send_counts(), committed=True)

    def test_sample_and_role_caps_leave_recovery_headroom(self):
        sample = yaml.safe_load((ROOT / "deploy/limits.yaml").read_text())
        defaults = self.sql("""
            SELECT jsonb_object_agg(lane, to_jsonb(r) - ARRAY['lane','workspace_id','group_id'])
              FROM request_limits r WHERE workspace_id IS NULL;
        """)
        self.assertEqual(json.loads(defaults), sample["shared"]["defaults"])
        self.assertLess(sample["proxy"]["request_timeout_ms"], sample["shared"]["lease_ms"])
        self.assertEqual(self.sql("""
            SELECT has_table_privilege('ant_proxy','request_limits','UPDATE'),
                   has_table_privilege('ant_proxy','request_agent_limits','INSERT'),
                   has_table_privilege('ant_worker','request_slots','SELECT'),
                   has_function_privilege('ant_ingest','admit_request(bytea,text,uuid)','EXECUTE');
        """), "f|f|f|f")
        budget = sample["database"]
        roles = budget["roles"]
        caps = json.loads(self.sql("""
            SELECT json_object_agg(rolname,rolconnlimit) FROM pg_roles
             WHERE rolname IN ('ant_proxy','ant_worker','ant_ingest','ant_jobs');
        """))
        self.assertEqual(caps, {name: role["role_cap"] for name, role in roles.items()})
        for stage in ("before", "peak"):
            counts = {name: role[stage] * role["per_process"] for name, role in roles.items()}
            self.assertTrue(all(counts[name] <= cap for name, cap in caps.items()))
            self.assertEqual(sum(counts.values()), budget["totals"][stage])
        available = int(self.sql("""
            SELECT current_setting('max_connections')::integer
                 - current_setting('superuser_reserved_connections')::integer
                 - current_setting('reserved_connections')::integer;
        """))
        self.assertLess(sum(caps.values()) + budget["recovery_reserve"], available)
        alerts = sample["alerts"]
        self.assertEqual(float(self.sql(alerts["oldest_unhinted_sql"])), 0)
        self.request(SEND, data=message(), key="pending", status=201)
        self.sql("UPDATE event_outbox SET created_at=clock_timestamp()-interval '61 seconds'")
        self.assertGreater(float(self.sql(alerts["oldest_unhinted_sql"])), alerts["oldest_unhinted_warn_seconds"])
