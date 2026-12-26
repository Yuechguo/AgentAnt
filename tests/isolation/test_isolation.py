import sqlite3
import unittest
from contextlib import closing

from oracle import (
    EXPECTED, SCENARIO, DeliveryMismatch, RestrictedBackend, Run,
    assert_deliveries, assert_transaction, interruptible,
)


class MarkerTests(unittest.TestCase):
    def test_fresh_runs_and_authorized_reads(self):
        run, other = Run(), Run()
        self.assertNotEqual(run.run_id, other.run_id)
        kinds = SCENARIO["samples"]
        self.assertEqual(len({r.marker(k) for r in (run, other) for k in kinds}), 10)
        cases = [
            ("private_message", "pd-routing", "route-a", "body"),
            ("private_message", "pd-routing", "cache-b", "body"),
            ("targeted_card", "pd-routing", "cache-b", "context"),
            ("raw_report", "local-site", "user-b", "source"),
            ("internal_case", "local-triage", "user-a", "case"),
            ("model_fragment", "local-session-1", "notes-a", "private_trace"),
        ]
        for kind, group, agent, channel in cases:
            run.check(agent, channel, {"data": run.sample(kind)}, group=group, require=kind)
        with self.assertRaisesRegex(AssertionError, "missing"):
            run.check("cache-b", "body", {}, require="private_message")

    def test_forbidden_bindings_and_outputs_do_not_echo_markers(self):
        run = Run()
        for kind, rule in EXPECTED["allow"].items():
            marker = run.marker(kind)
            for group, agent in EXPECTED["deny_bindings"]:
                with self.subTest(kind=kind, group=group, agent=agent):
                    with self.assertRaises(AssertionError) as failed:
                        run.check(agent, rule["channel"], {marker: 1}, group=group)
                    self.assertFalse(marker in repr(failed.exception))
            for channel in EXPECTED["deny_channels"]:
                with self.subTest(kind=kind, channel=channel):
                    payload = [{"data": run.sample(kind).encode()}]
                    with self.assertRaises(AssertionError) as failed:
                        run.check(rule["agents"][0], channel, payload, group=rule["group"])
                    self.assertFalse(marker in repr(failed.exception))

    def test_private_message_is_not_a_notification_or_a_count(self):
        run = Run()
        for _ in range(2):  # Repeated hints are not duplicate deliveries.
            run.check("cache-b", "notification", b'{"event_id":"e-1"}')
        run.check("review-c", "body", {"status": "checking windows"})
        run.check_count("cache-b", "body", "private_message", 1)
        run.check_count("review-c", "body", "private_message", 0)
        with self.assertRaises(AssertionError):
            run.check_count("review-c", "body", "private_message", 1)
        with self.assertRaises(AssertionError):
            run.check("cache-b", "body", run.sample("private_message"), epoch=2)
        with self.assertRaises(AssertionError):
            run.check("cache-b", "body", run.sample("private_message"), task="t-43")
        with self.assertRaises(AssertionError):
            run.check("cache-b", "body", run.sample("targeted_card"))

    def test_exact_version_scope_expiry_and_revocation(self):
        run = Run(now="2026-12-25T07:59:59Z")
        backend = RestrictedBackend(run)
        for agent, ref, scope in [
            ("review-c", "ev-12@r5", {}), ("route-a", "ctx-a7@3", {}),
            ("route-a", "ev-12@r5", {"group": "isolated-lab"}),
            ("cache-b", "ctx-a7@3", {"task": "t-43"}),
            ("cache-b", "ctx-a7@3", {"epoch": 2}), ("cache-b", "ctx-a7@4", {}),
        ]:
            self.assertTrue(backend.read(agent, ref, **scope) is None)
        self.assertEqual(backend.reads, 0)
        card = backend.read("cache-b", "ctx-a7@3")
        run.check("cache-b", "context", card, require="targeted_card")
        run.advance(1)
        self.assertTrue(backend.read("cache-b", "ctx-a7@3") is None)
        with self.assertRaises(AssertionError):
            run.check("cache-b", "context", card)
        backend.revoked.add(("cache-b", "ev-12@r5"))
        self.assertTrue(backend.read("cache-b", "ev-12@r5") is None)
        self.assertEqual(backend.reads, 1)


class ReconciliationTests(unittest.TestCase):
    def test_exact_delivery_differences(self):
        expected = EXPECTED["deliveries"]
        good = ("msg-31", "cache-b", 1)
        extra = ("msg-31", "review-c", 1)
        rejoined = ("msg-31", "cache-b", 2)
        assert_deliveries(expected, [
            {"message_id": "msg-31", "recipient_agent_id": "cache-b", "membership_epoch": 1}
        ])
        for rows, missing, unexpected, duplicates in [
            ([], {good}, set(), {}),
            ([good, extra], set(), {extra}, {}),
            ([good, good], set(), set(), {good: 1}),
            ([rejoined], {good}, {rejoined}, {}),
        ]:
            with self.assertRaises(DeliveryMismatch) as failed:
                assert_deliveries(expected, rows)
            error = failed.exception
            self.assertEqual((error.missing, error.extra, error.duplicates),
                             (missing, unexpected, duplicates))
        with self.assertRaises(ValueError):
            assert_deliveries([good, good], [good, good])

    def test_observed_ids_stay_out_of_reports(self):
        marker = Run().marker("raw_report")
        with self.assertRaises(DeliveryMismatch) as failed:
            assert_deliveries([], [(marker, "cache-b", 1)])
        self.assertFalse(marker in repr(failed.exception))

    def test_full_snapshot_catches_equal_size_substitution(self):
        plan = SCENARIO["delivery_load"]
        target = EXPECTED["delivery_load"]
        n = plan["singles"] + plan["doubles"]
        frozen = [(i, "cache-b", 1) for i in range(n)]
        frozen.extend((i, "review-c", 1) for i in range(plan["singles"], n))
        self.assertEqual(n, target["messages"])
        self.assertEqual(n + plan["replays"], target["attempts"])
        self.assertEqual(len(frozen), target["deliveries"])
        assert_deliveries(frozen, reversed(frozen))
        with self.assertRaisesRegex(DeliveryMismatch, "missing=1, extra=0, duplicate=1"):
            assert_deliveries(frozen, frozen[1:] + [frozen[-1]])

    def test_interruption_and_original_key_retry_in_memory(self):
        tables = ("messages", "deliveries", "command_receipts", "audit_events", "event_outbox")
        key = SCENARIO["send"]["operation_key"]
        for point in [None, *SCENARIO["interruptions"]]:
            with self.subTest(point=point), closing(sqlite3.connect(":memory:")) as db:
                for table in tables:
                    db.execute(f"CREATE TABLE {table} (op TEXT PRIMARY KEY)")

                def send(at=None):
                    with interruptible(db, at) as tx:
                        for name in tables:
                            tx.execute(f"INSERT OR IGNORE INTO {name} VALUES (?)", (key,))

                def counts():
                    return {t: db.execute(f"SELECT count(*) FROM {t}").fetchone()[0] for t in tables}

                if point is None:
                    send()
                else:
                    with self.assertRaises(ConnectionAbortedError):
                        send(point)
                assert_transaction(counts(), committed=point != "before_commit")
                with self.assertRaises(ValueError):
                    assert_transaction(counts(), committed=None)
                send()
                assert_transaction(counts(), committed=True)
                with self.assertRaisesRegex(AssertionError, "event_outbox"):
                    assert_transaction({**counts(), "event_outbox": 0}, committed=True)
