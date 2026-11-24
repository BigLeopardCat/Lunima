"""Verify shared cooldown admission and the fixed simulation budget."""

import sqlite3
import unittest
from collections import Counter
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Barrier, Event
from types import SimpleNamespace
from unittest.mock import patch

from tau2_lunima import run
from tau2_lunima.ledger import Ledger, stop_run
from tau2_lunima.rate_limit import classify_limit


class RunTest(unittest.TestCase):
    def test_unknown_429_canary_runs_only_first_unclaimed_slot_and_retains_fence(self):
        tasks = [SimpleNamespace(id=str(task)) for task in range(3)]
        seeds = [2345]
        stop = {"status": 429, "reason": "rate_limit"}
        with TemporaryDirectory() as temporary:
            output = Path(temporary)
            path = output / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                self.assertTrue(ledger.claim("upstream", "0", 0, 2345))
                ledger.finish("upstream", "0", 0, "scored", {})
                stop_run(path, stop)
                with (
                    patch.object(
                        run,
                        "run_simulation",
                        return_value=("provider_stopped", {"elapsed_seconds": 1}),
                    ) as simulate,
                    patch("builtins.print"),
                ):
                    run.run_canary(
                        run.plan_cases(tasks, seeds), ledger, "openai/fixture", {}, output, 100
                    )
                simulate.assert_called_once()
                self.assertEqual(simulate.call_args.args[0].key, ("lunima", "0", 0))
                self.assertEqual(
                    ledger.canary(),
                    {
                        "arm": "lunima",
                        "task": "0",
                        "trial": 0,
                        "preflight_at": 100,
                        "previous_stop": stop,
                        "status": "provider_stopped",
                    },
                )
                self.assertEqual(ledger.stop_reason(), stop)
                self.assertFalse(ledger.claim("lunima", "1", 0, 2345))
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                with self.assertRaisesRegex(ValueError, "does not permit"):
                    ledger.claim_canary("lunima", "1", 0, 2345, 200)
                self.assertEqual(len(list(ledger.records())), 2)

    def test_only_unclaimed_plan_slots_run_after_cooldown(self):
        tasks = [SimpleNamespace(id=str(task)) for task in range(50)]
        seeds = [2345, 3456]
        simultaneous = Barrier(2, timeout=5)
        stopped = Event()
        writes = Counter()
        clock = SimpleNamespace(now=100)
        summary = {}
        with TemporaryDirectory() as temporary:
            output = Path(temporary)
            path = output / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                first_pair = set(case.key for case in list(run.plan_cases(tasks, seeds))[:2])

                def simulation(case, *_):
                    writes[case.key] += 1
                    if case.key in first_pair:
                        simultaneous.wait()
                        if case.arm == "lunima":
                            stop_run(
                                path,
                                classify_limit(
                                    {"code": "rate_limit_exceeded"}, {"Retry-After": "5"}, clock.now
                                ),
                            )
                            stopped.set()
                        simultaneous.wait()
                    return "failed", {"elapsed_seconds": 1}

                def sleep(seconds):
                    records = list(ledger.records())
                    summary.update(claim_count=len(records), requested=seconds)
                    self.assertFalse(any(row["status"] == "running" for row in records))
                    self.assertEqual(sum(writes.values()), 2)
                    self.assertTrue(stopped.is_set())
                    clock.now += seconds

                timer = SimpleNamespace(sleep=sleep, time=lambda: clock.now)
                with (
                    patch.object(run, "run_simulation", simulation),
                    patch.object(run, "time", timer),
                    patch("builtins.print"),
                ):
                    run.run_cases(
                        run.plan_cases(tasks, seeds),
                        ledger,
                        "openai/fixture",
                        {},
                        output,
                        2,
                        stopped,
                        "fixture",
                    )
                self.assertEqual(summary, {"claim_count": 2, "requested": 5})
                self.assertEqual(len(list(ledger.records())), 200)
                self.assertEqual(set(writes.values()), {1})
                self.assertEqual(len(writes), 200)
                self.assertEqual(ledger.cleared_stops()[0]["at"], 105)

    def test_fail_fast_leaves_a_short_stop_and_unclaimed_simulations(self):
        tasks = [SimpleNamespace(id="1")]
        with TemporaryDirectory() as temporary:
            output = Path(temporary)
            path = output / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                stop = classify_limit({"code": "rate_limited"}, {"Retry-After": "5"}, 100)
                stopped = Event()
                stop_run(path, stop)
                with (
                    patch.object(run, "run_simulation") as simulate,
                    patch.object(run.time, "sleep") as sleep,
                ):
                    run.run_cases(
                        run.plan_cases(tasks, [2345]),
                        ledger,
                        "openai/fixture",
                        {},
                        output,
                        1,
                        stopped,
                        "fixture",
                        fail_fast=True,
                    )
                simulate.assert_not_called()
                sleep.assert_not_called()
                self.assertEqual(ledger.stop_reason(), stop)
                self.assertEqual(list(ledger.records()), [])
