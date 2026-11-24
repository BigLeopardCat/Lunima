"""Verify that restarting preserves claims and quota stops."""

from __future__ import annotations

import sqlite3
import unittest
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory

from tau2_lunima.ledger import Ledger, read_canary, read_stop, stop_run
from tau2_lunima.rate_limit import classify_limit


class LedgerTest(unittest.TestCase):
    def test_canary_resume_requires_score_bound_to_current_stop(self):
        for replace_stop in (False, True):
            with self.subTest(replace_stop=replace_stop), TemporaryDirectory() as temporary:
                path = Path(temporary) / "ledger.sqlite"
                with closing(sqlite3.connect(path)) as connection:
                    ledger = Ledger(connection, {"test": True})
                    original = {"status": 429, "reason": "rate_limit"}
                    stop_run(path, original)
                    with self.assertRaisesRegex(ValueError, "no matching"):
                        ledger.resume_verified_canary(101)
                    self.assertTrue(ledger.claim_canary("lunima", "0", 0, 123, 100))
                    with self.assertRaisesRegex(ValueError, "no matching"):
                        ledger.resume_verified_canary(101)
                    ledger.finish("lunima", "0", 0, "scored", {})
                    self.assertEqual(read_canary(path)["previous_stop"], original)
                    if replace_stop:
                        stop_run(path, classify_limit({}, {}, 102))
                        with self.assertRaisesRegex(ValueError, "no matching"):
                            ledger.resume_verified_canary(103)
                        self.assertFalse(ledger.claim("lunima", "1", 0, 123))
                    else:
                        ledger.resume_verified_canary(103)
                        self.assertIsNone(ledger.stop_reason())
                        self.assertFalse(ledger.claim("lunima", "0", 0, 123))
                        self.assertTrue(ledger.claim("lunima", "1", 0, 123))
                        cleared = ledger.cleared_stops()[0]
                        self.assertEqual(cleared["via"], "verified_quota_canary")
                        self.assertEqual(cleared["preflight_at"], 103)

    def test_resume_broker_only_admits_unclaimed_slots(self):
        with TemporaryDirectory() as temporary:
            path = Path(temporary) / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                self.assertTrue(ledger.claim("upstream", "0", 0, 123))
                self.assertTrue(ledger.claim("lunima", "0", 0, 123))
                ledger.finish("upstream", "0", 0, "failed", {"error_type": "FixtureError"})
                stop_run(path, {"status": 503, "reason": "broker_unavailable"})
                self.assertFalse(ledger.claim("upstream", "1", 0, 123))
                ledger.recover()
                ledger.resume_broker()
                self.assertIsNone(ledger.stop_reason())
                self.assertEqual(ledger.cleared_stops()[0]["status"], 503)
                self.assertFalse(ledger.claim("upstream", "0", 0, 123))
                self.assertFalse(ledger.claim("lunima", "0", 0, 123))
                self.assertTrue(ledger.claim("upstream", "1", 0, 123))
                self.assertEqual(
                    {row["status"] for row in ledger.records()},
                    {"failed", "interrupted", "running"},
                )

    def test_quota_and_rate_limits_are_persistent(self):
        for status, reason in ((402, "quota"), (429, "rate_limit")):
            with self.subTest(status=status), TemporaryDirectory() as temporary:
                path = Path(temporary) / "ledger.sqlite"
                with closing(sqlite3.connect(path)) as connection:
                    ledger = Ledger(connection, {"test": True})
                    stop = {"status": status, "reason": reason}
                    stop_run(path, stop)
                    with self.assertRaisesRegex(ValueError, "HTTP 503"):
                        ledger.resume_broker()
                    self.assertEqual(ledger.stop_reason(), stop)
                    self.assertFalse(ledger.claim("upstream", "0", 0, 123))
                    self.assertIsNone(ledger.next_cooldown())
                    self.assertFalse(ledger.resume_cooldown(1800000000))

    def test_short_cooldown_drains_claims_and_is_spent_across_restart(self):
        with TemporaryDirectory() as temporary:
            path = Path(temporary) / "ledger.sqlite"
            plan = {"test": True}
            stop = classify_limit({"code": "rate_limit_exceeded"}, {"Retry-After": "5"}, 100)
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, plan)
                self.assertTrue(ledger.claim("lunima", "0", 0, 123))
                stop_run(path, stop)
                self.assertEqual(read_stop(path), stop)
                self.assertFalse(ledger.claim("upstream", "0", 0, 123))
                self.assertFalse(ledger.resume_cooldown(105))
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, plan)
                ledger.recover()
                self.assertFalse(ledger.resume_cooldown(104.999))
                self.assertTrue(ledger.resume_cooldown(105))
                self.assertEqual(ledger.cleared_stops(), [{"at": 105, **stop}])
                self.assertFalse(ledger.claim("lunima", "0", 0, 123))
                self.assertTrue(ledger.claim("upstream", "0", 0, 123))
                stop_run(path, stop | {"observed_at": 200, "retry_not_before": 205})
                self.assertIsNone(ledger.next_cooldown())
                self.assertFalse(ledger.resume_cooldown(205))

    def test_inflight_quota_cannot_be_hidden_by_earlier_short_limit(self):
        with TemporaryDirectory() as temporary:
            path = Path(temporary) / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                short = classify_limit({"type": "rate_limit_exceeded"}, {"Retry-After": "5"}, 100)
                quota = classify_limit({"type": "insufficient_quota"}, {"Retry-After": "1"}, 101)
                stop_run(path, short)
                stop_run(path, quota)
                stop_run(path, short)
                self.assertEqual(ledger.stop_reason(), quota)
                self.assertIsNone(ledger.next_cooldown())
                self.assertFalse(ledger.resume_cooldown(106))
