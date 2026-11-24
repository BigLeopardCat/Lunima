"""Verify that restarting preserves claims and quota stops."""

from __future__ import annotations

import sqlite3
import unittest
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory

from tau2_lunima.ledger import Ledger, stop_run


class LedgerTest(unittest.TestCase):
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
