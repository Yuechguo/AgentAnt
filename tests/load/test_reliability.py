"""Offline checks for the drivers themselves. No binaries, sockets or database."""

import asyncio
from contextlib import redirect_stderr
from io import StringIO
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import AsyncMock, Mock, patch
from uuid import uuid4

from tests.ha import business, failover, local, pg16
from tests.load import measure, mixed, reconcile
from tests.load.measure import Plan, Slot, window
from tests.load.streams import Stream, frames
from tests.load.workload import Run


class Guardrails(unittest.TestCase):
    def test_both_opt_ins_required_and_invalid_arguments_not_echoed(self):
        secret = "postgresql://example.invalid/private"
        for cases in (("failover", "restore"), ("t04", "t24")):
            base = [cases[0], "--local-disposable"]
            for args in (base, base + ["--release"], [cases[0], "--quick"], [cases[0], "--local", "--full"],
                         base + ["--small", "--full"], base + ["--small", "--url", secret],
                         [secret, "--local-disposable", "--quick"]):
                output = StringIO()
                with patch.object(sys, "argv", ["driver", *args]), redirect_stderr(output):
                    with self.assertRaises(SystemExit) as caught:
                        local.arguments("test", cases)
                self.assertEqual(caught.exception.code, 2)
                self.assertNotIn(secret, output.getvalue())
            for mode in ("--small", "--quick", "--full"):
                for flags in ([], ["--release"]):
                    with patch.object(sys, "argv", ["driver", *base, mode, *flags]):
                        options = local.arguments("test", cases)
                    self.assertEqual((options.small, options.full), (mode != "--full", mode == "--full"))
                    self.assertEqual(options.release, mode == "--full" or bool(flags))

    def test_partial_errors_redacted(self):
        self.assertEqual(local.reason(ExceptionGroup("raw", [ValueError("raw")])), "ValueError")
        failure = ExceptionGroup("raw", [ExceptionGroup("raw", [local.Failure("safe label")])])
        self.assertEqual(local.reason(failure), "safe label")

    def test_corrupt_fences_never_reach_sql(self):
        path, copy = Mock(spec=Path), Mock()
        path.is_file.return_value = True
        path.is_symlink.return_value = False
        path.read_bytes.return_value = b"incomplete"
        with self.assertRaises(local.Failure):
            pg16.replay_fences(copy, path, b"\0" * 32)
        copy.sql.assert_not_called()

    def test_wal_feedback_has_two_distinct_lower_bounds_and_must_be_unambiguous(self):
        primary = Mock()
        primary.sql.return_value = "0/4052000|0/4051FF8|0/4051F20"
        mark = failover.Watermark.capture(primary)
        check = mark.condition()
        self.assertNotIn(mark.local_flush, check)
        self.assertIn("pg_last_wal_receive_lsn() >= '0/4051FF8'", check)
        self.assertIn("pg_last_wal_replay_lsn() >= '0/4051F20'", check)
        for invalid in ("", "0/10||0/A", "0/10|0/8|0/A", "0/9|0/10|0/A",
                        "0/10|0/10|0/0", "0/10|0/A|0/A\n0/10|0/A|0/A"):
            primary.sql.return_value = invalid
            with self.assertRaises(RuntimeError):
                failover.Watermark.capture(primary)

    def test_candidate_with_correct_watermarks_but_missing_mail_is_not_promoted(self):
        standby = Mock()
        standby.sql.return_value = "t"
        mark = failover.Watermark("0/100", "0/80", "0/80")
        with patch.object(pg16, "ctl") as ctl, patch.object(pg16, "snapshot", return_value={"messages": []}):
            with self.assertRaisesRegex(local.Failure, "business snapshot"):
                pg16.promote(standby, mark, {"messages": [{"id": "confirmed"}]})
            ctl.assert_not_called()

    def test_lost_reply_keeps_original_mail_order(self):
        client = business.Client(Mock(tokens={"route-a": "fixture"}), None)
        client.call = Mock(return_value=("request", {}))
        with patch.object(business, "opened"), patch.object(business, "record"):
            client.in_flight(business.letter("lost"))
            client.commit(business.letter("accepted"))
            client.in_flight(business.letter("blocked"))
            client.resolve = Mock(side_effect=[{"status": "committed", "result": {}}, {"status": "unknown"}])
            client.resolve_unknown("lost", True)
            retry = client.resolve_unknown("blocked", False)
            self.assertEqual(client.sent, ["lost", "accepted"])
            client.commit(retry)
            self.assertEqual(client.sent, ["lost", "accepted", "blocked"])
            self.assertFalse(client.unknown)


class Accounting(unittest.TestCase):
    def test_fixed_full_profiles(self):
        self.assertEqual(Plan.for_case(False, False), Plan(100, 10, 60, 600, 1, 0, 0))
        mixed = Plan.for_case(True, False)
        self.assertEqual(mixed, Plan(100, 10, 60, 600, 12, 50, 60))
        self.assertEqual(mixed.total, 7200)

    def test_git_slot_includes_dispatch_and_never_rounds_away_a_missed_deadline(self):
        with patch.object(mixed, "time") as clock, patch.object(mixed, "record") as log:
            clock.monotonic.side_effect = [100.25, 101.75, 102, 104, 105.9999999]
            slot = mixed.ImportSlot(1, 100)
            slot.mark("dispatch", deadline_error="late start")
            slot.mark("upload")
            with self.assertRaisesRegex(local.Failure, "late finish"):
                slot.mark("return", deadline_error="late finish")
            log.assert_called_once_with("git_slot_missed", slot=1, elapsed_ms=2000,
                                        stage_ms={"dispatch": 250, "upload": 1500, "return": 250})
            with self.assertRaisesRegex(local.Failure, "late start"):
                mixed.ImportSlot(2, 102).mark("dispatch", deadline_error="late start")
            mixed.ImportSlot(3, 104).mark("return", deadline_error="late finish")
            self.assertEqual(log.call_count, 2)

    def test_denominator_and_inclusive_ten_seconds(self):
        slots = [Slot(i, "a", "201", entry=0, commit=1, hint=2) for i in range(6000)]
        slots[0].status = "transport"  # even if a later join finds a commit and hint
        slots[1].status = "429"
        slots[2].status = "missed_slot"
        slots[3].status = "503"
        slots[4].hint = None
        slots[5].hint = 10_000_002
        slots[6].hint = 10_000_001
        result = window(slots)
        self.assertTrue(result["target_met"])
        self.assertEqual(result["notified_10s"], 5994)
        self.assertEqual((result["failed"], result["not_notified"], result["after_10s"]), (4, 1, 1))
        slots[6].hint += 1
        self.assertFalse(window(slots)["target_met"])

    def test_strict_nearest_rank_and_separate_failures(self):
        slow = Slot(0, "a", "201", entry=0, commit=800_000, hint=5_800_000)
        fast = Slot(1, "a", "201", entry=0, commit=1, hint=2)
        self.assertTrue(window([fast] * 99 + [slow])["target_met"])
        stats = window([fast] * 98 + [slow] * 2)
        self.assertFalse(stats["target_met"])
        self.assertEqual((stats["commit_p99_ms"], stats["notify_p99_ms"]), (800, 5000))
        self.assertFalse(window([Slot(0, "a", "201", entry=0, commit=300_000, hint=300_001)])["target_met"])
        self.assertFalse(window([Slot(0, "a", "201", entry=0, commit=1, hint=2_000_001)])["target_met"])
        missing = window([Slot(0, "a", "201", entry=0, commit=1000)])
        self.assertEqual((missing["commit_p95_ms"], missing["notify_p95_ms"]), (1, "inf"))
        self.assertEqual(window([Slot(0, "a", "429")])["commit_p99_ms"], "inf")
        with self.assertRaises(local.Failure):
            window([Slot(0, "a", "201", entry=0, commit=3, hint=2)])

    def test_warmup_and_windows_are_not_pooled(self):
        slots = [Slot(0, "a"), Slot(1, "a", "201", entry=0, commit=1, hint=2),
                 Slot(2, "a", "201", entry=0, commit=900_000, hint=900_001)]
        plan = Plan(1, 1, 1, 1, 2, 0, 0)
        with patch.object(measure, "record") as log:
            with self.assertRaises(local.Failure):
                measure.report(plan, slots, False, False)
            self.assertEqual([c.kwargs["passed"] for c in log.call_args_list[1:]], [True, False])
            measure.report(plan, slots, True, False)
            self.assertIsNone(log.call_args.kwargs["target_met"])

    def test_durable_diff_and_reconnect_must_match_specific_event(self):
        slot = Slot(1, None, "201", request_id="req", message_id="m", thread_id="t", entry=1, reconnect=3)
        row = ("lab", slot.group, slot.digest, "m", "t", "", "2", "req", "a", "1", "1", "d", "e")
        stream, lab = Stream("a", "a"), Mock(tokens={"a": "fixture"})
        stream.history[1] = ("e", 4)
        lab.sql.return_value = "1|1|2|1|1|1|1"
        with patch.object(reconcile, "rows") as rows, patch.object(reconcile, "record"), \
                patch.object(reconcile, "inbox", return_value=1):
            def verify():
                reconcile.reconcile(lab, [None], [slot], {slot.group: ["a"]}, {"a": [stream]})

            rows.return_value = [row]
            verify()
            for bad in ([], [row, row], [(*row[:-1], "other")], [(*row[:9], "2", *row[10:])]):
                rows.return_value = bad
                with self.assertRaises(local.Failure):
                    verify()
            rows.return_value = [row]
            stream.history[1] = ("e", 60_000_004)
            with self.assertRaises(local.Failure):
                verify()


class Readers(unittest.IsolatedAsyncioTestCase):
    async def test_split_chunks_keepalive_and_duplicate_first_hint(self):
        event = str(uuid4())
        hint = {"event_id": event, "position": 1, "schema_version": 1, "type": "inbox.updated"}
        wire = f":\r\n\r\nid: {event}\r\ndata: {json.dumps(hint)}\r\n\r\n".encode()
        reader = asyncio.StreamReader()
        for chunk in (wire[:2], wire[2:31], wire[31:-1], wire[-1:]):
            reader.feed_data(f"{len(chunk):x}\r\n".encode() + chunk + b"\r\n")
        reader.feed_eof()
        parsed = frames(reader, True)
        frame = await anext(parsed)
        await parsed.aclose()
        stream = Stream("a", "a")
        stream.observe(frame, 100)
        stream.observe(frame, 201)
        self.assertEqual((stream.history, stream.last, stream.duplicates), ({1: (event, 100)}, event, 1))
        for bad in (b": resync_required\nretry: 500", frame.replace(event.encode(), str(uuid4()).encode()),
                    frame.replace(b'"position": 1', b'"position": true')):
            with self.assertRaises(local.Failure):
                stream.observe(bad, 300)

    async def test_reconnect_uses_actual_previous_proxy(self):
        run = Run.__new__(Run)
        run.ports, run.lab = [1, 2], Mock(tokens={"a": "fixture"})
        stream = Stream("a", "a")
        stream.open = AsyncMock()
        for old in (2, 1):
            stream.port = old
            await run.connect(None, [stream], move=True)
            self.assertEqual(stream.open.await_args.args[1], 3 - old)
