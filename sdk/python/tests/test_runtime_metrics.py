"""First-dispatch attribution and durable task budgets on the installed runtime."""

import asyncio
import os
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import (
    Conflict,
    Context,
    Decision,
    ExecutionLimits,
    Grant,
    ModelRateLimited,
    NotFound,
    Reconciliation,
    Runtime,
    Tool,
)

RECORD = Grant("record", "test")


def read_once(view):
    if view["observations"]:
        return Decision.complete(view["observations"][-1]["output"])
    return Decision.act(RECORD.tool, RECORD.resource, view["goal"])


class RuntimeMetricsContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.ctx = Context("test", str(uuid4()), "metrics", "worker")
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        self.database = {"postgres": url} if url else {"sqlite": Path(temp.name) / "runtime.db"}

    def host(self, model=read_once, execute=lambda call: call.input, reconcile=None, workers=1):
        return Runtime(
            **self.database,
            workers=workers,
            model=model,
            tools={RECORD.tool: Tool(execute, reconcile=reconcile)},
        )

    async def test_attributes_queue_model_and_tool_without_exporting_task_contents(self):
        model_started, model_release = asyncio.Event(), asyncio.Event()
        tool_started, tool_release = asyncio.Event(), asyncio.Event()

        async def model(view):
            if view["goal"] == "private first" and not view["observations"]:
                model_started.set()
                await model_release.wait()
            return read_once(view)

        async def execute(call):
            if call.input == "private first":
                tool_started.set()
                await tool_release.wait()
            return call.input

        async with self.host(model, execute) as rt:
            first = await rt.submit(self.ctx, "private first", grants=[RECORD])
            try:
                await asyncio.wait_for(model_started.wait(), 10)
                queued = await rt.submit(self.ctx, "private second", grants=[RECORD])
                gauges = await rt.metrics()
                self.assertEqual(
                    (
                        gauges["workers"],
                        gauges["occupied_slots"],
                        gauges["model_slots"],
                        gauges["tool_slots"],
                        gauges["queued"],
                    ),
                    (1, 1, 1, 0, 1),
                )
                self.assertIsNone((await queued.timing())["model_started_at_ms"])
                self.assertIsNone((await queued.timing())["worker_started_at_ms"])
                pending = await first.timing()
                self.assertIsNotNone(pending["model_started_at_ms"])
                self.assertIsNone(pending["model_finished_at_ms"])
                self.assertIsNone(pending["dispatched_at_ms"])
                model_release.set()
                await asyncio.wait_for(tool_started.wait(), 10)
                gauges = await rt.metrics()
                self.assertEqual(
                    (
                        gauges["model_calls"],
                        gauges["model_slots"],
                        gauges["tool_slots"],
                        gauges["tool_calls"],
                        gauges["queued"],
                    ),
                    (1, 0, 1, 0, 1),
                )
                dispatched = await first.timing()
                self.assertEqual(dispatched["model_outcome"], "returned")
                self.assertIsNotNone(dispatched["dispatched_at_ms"])
                self.assertIsNone(dispatched["observed_at_ms"])
            finally:
                model_release.set()
                tool_release.set()
            self.assertEqual((await first.wait(timeout=10))["artifact"], "private first")
            self.assertEqual((await queued.wait(timeout=10))["artifact"], "private second")
            final = await first.timing(version=1)
            ordered = [
                final[k]
                for k in (
                    "admitted_at_ms",
                    "worker_started_at_ms",
                    "model_started_at_ms",
                    "model_finished_at_ms",
                    "dispatched_at_ms",
                    "observed_at_ms",
                )
            ]
            self.assertEqual(ordered, sorted(ordered))
            self.assertGreaterEqual(final["model_elapsed_ms"], 0)
            gauges = await rt.metrics()
            self.assertEqual(
                (gauges["model_calls"], gauges["tool_calls"], gauges["queued"]), (4, 2, 0)
            )
            self.assertNotIn("private", str((final, gauges)))
            with self.assertRaises(NotFound):
                await rt.task(replace(self.ctx, agent="foreign"), first.id).timing()
            with self.assertRaises(NotFound):
                await first.timing(version=2)
        async with self.host() as rt:
            self.assertEqual(await rt.task(self.ctx, first.id).timing(), final)
            self.assertEqual((await rt.metrics())["model_calls"], 0)

    async def test_first_callback_classifies_explicit_provider_errors(self):
        for error, outcome in (
            (TimeoutError("private timeout message"), "timeout"),
            (ModelRateLimited("private provider limit"), "rate_limited"),
            (ValueError("private text mentions HTTP 429"), "error"),
        ):
            with self.subTest(outcome=outcome):

                def reject(view):
                    raise error

                async with self.host(reject) as rt:
                    task = await rt.submit(self.ctx, "query", grants=[RECORD])
                    self.assertEqual((await task.wait(timeout=10))["state"], "failed")
                    timing = await task.timing()
                    self.assertEqual(timing["model_outcome"], outcome)
                    self.assertIsNotNone(timing["model_elapsed_ms"])
                    self.assertIsNone(timing["dispatched_at_ms"])
                    self.assertNotIn("private", str(timing))
                    self.assertEqual((await rt.metrics())["model_calls"], 1)

                async with self.host() as rt:
                    self.assertEqual(await rt.task(self.ctx, task.id).timing(), timing)

    async def test_budget_survives_steering_cancellation_restart_and_submit_replay(self):
        calls = []

        def model(view):
            if view["goal"] == "original" and len(view["observations"]) < 2:
                return Decision.act(RECORD.tool, RECORD.resource, str(len(view["observations"])))
            return read_once(view)

        def execute(call):
            calls.append((call.task, call.version, call.operation))
            return call.input

        original = ExecutionLimits(max_tool_calls=1)
        async with self.host(model, execute) as rt:
            task = await rt.submit(
                self.ctx, "original", grants=[RECORD], limits=original, command_id="submit"
            )
            held = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(
                held["waiting_on"], [{"kind": "execution_limit", "reason": "max_tool_calls"}]
            )
            self.assertEqual(len(held["observations"]), 1)
            other = await rt.submit(self.ctx, "independent", grants=[RECORD])
            self.assertEqual((await other.wait(timeout=10))["artifact"], "independent")
            await task.set_limits(original, version=1)
            self.assertEqual((await task.snapshot())["state"], "waiting")
            self.assertEqual(
                (await task.steer("replacement", version=1, replace=True))["version"], 2
            )
            self.assertEqual(
                (await task.wait(states=["waiting"], timeout=10))["limits"]["max_tool_calls"], 1
            )
            self.assertIsNone((await task.timing(version=2))["dispatched_at_ms"])
            with self.assertRaises(Conflict):
                await task.set_limits(ExecutionLimits(max_tool_calls=99), version=1)
            sibling = await rt.submit(
                self.ctx, "cancelled", grants=[RECORD], limits=ExecutionLimits(max_tool_calls=0)
            )
            await sibling.wait(states=["waiting"], timeout=10)
            await sibling.cancel(version=1)
        async with self.host(model, execute) as rt:
            current = rt.task(self.ctx, task.id)
            self.assertEqual((await current.snapshot())["state"], "waiting")
            new = ExecutionLimits(max_tool_calls=2)
            first = await current.set_limits(new, version=2, command_id="extend")
            self.assertEqual(first, await current.set_limits(new, version=2, command_id="extend"))
            replay = await rt.submit(
                self.ctx, "original", grants=[RECORD], limits=original, command_id="submit"
            )
            self.assertEqual(replay.id, current.id)
            with self.assertRaises(Conflict):
                await rt.submit(
                    self.ctx, "original", grants=[RECORD], limits=new, command_id="submit"
                )
            self.assertEqual((await current.wait(timeout=10))["artifact"], "replacement")
            self.assertEqual((await rt.task(self.ctx, sibling.id).snapshot())["state"], "cancelled")
            self.assertNotIn(sibling.id, [task_id for task_id, _, _ in calls])
            self.assertEqual(
                [version for task_id, version, _ in calls if task_id == current.id], [1, 2]
            )
            self.assertEqual(len(calls), len({operation for _, _, operation in calls}))
            self.assertIsNotNone((await current.timing(version=1))["observed_at_ms"])
            self.assertIsNotNone((await current.timing(version=2))["observed_at_ms"])

    async def test_deadline_rechecked_under_dispatch_lock_and_before_first_model(self):
        entered, release = asyncio.Event(), asyncio.Event()
        executed = []

        async def model(view):
            entered.set()
            await release.wait()
            return read_once(view)

        def execute(call):
            executed.append(call.operation)
            return call.input

        expired = ExecutionLimits(deadline_ms=1)
        async with self.host(model, execute) as rt:
            past = await rt.submit(
                self.ctx, "expired on admission", grants=[RECORD], limits=expired
            )
            self.assertEqual(
                (await past.wait(states=["waiting"], timeout=10))["waiting_on"],
                [{"kind": "execution_limit", "reason": "deadline"}],
            )
            self.assertIsNone((await past.timing())["model_started_at_ms"])
            self.assertIsNotNone((await past.timing())["worker_started_at_ms"])
            task = await rt.submit(self.ctx, "expired in callback", grants=[RECORD])
            try:
                await asyncio.wait_for(entered.wait(), 10)
                await task.set_limits(expired, version=1)
            finally:
                release.set()
            held = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(
                held["waiting_on"], [{"kind": "execution_limit", "reason": "deadline"}]
            )
            self.assertEqual(executed, [])
            await past.cancel(version=1)
            await task.set_limits(ExecutionLimits(), version=1)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "expired in callback")
            self.assertEqual(len(executed), 1)

    async def test_limit_change_preserves_uncertain_write_review_and_operation_identity(self):
        ledger = {}
        visible = False

        def write(call):
            self.assertNotIn(call.operation, ledger)
            ledger[call.operation] = call.input
            raise TimeoutError("response lost after commit")

        def reconcile(call):
            return (
                Reconciliation.applied(ledger[call.operation])
                if visible
                else Reconciliation.unknown("no receipt yet")
            )

        async with self.host(read_once, write, reconcile) as rt:
            task = await rt.submit(
                self.ctx, "record", grants=[RECORD], limits=ExecutionLimits(max_tool_calls=1)
            )
            pending = await task.wait(states=["waiting"], timeout=10)
            operation = pending["pending_receipts"][0]["operation"]
            self.assertEqual(
                pending["waiting_on"], [{"kind": "receipt_review", "operation": operation}]
            )
            await task.set_limits(ExecutionLimits(max_tool_calls=0, deadline_ms=1), version=1)
            self.assertEqual((await task.snapshot())["waiting_on"], pending["waiting_on"])
        async with self.host(read_once, write, reconcile) as rt:
            task = rt.task(self.ctx, task.id)
            visible = True
            await task.recheck(operation)
            held = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(
                held["waiting_on"], [{"kind": "execution_limit", "reason": "deadline"}]
            )
            self.assertEqual(held["observations"][0]["output"], "record")
            await task.set_limits(ExecutionLimits(max_tool_calls=0), version=1)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "record")
            self.assertEqual(ledger, {operation: "record"})
            self.assertEqual(sum(e["kind"] == "dispatched" for e in await task.trace()), 1)

    async def test_overlapping_revision_counts_the_inflight_operation(self):
        entered, release = asyncio.Event(), asyncio.Event()
        operations = []

        async def read(call):
            operations.append((call.version, call.operation))
            if call.version == 1:
                entered.set()
                await release.wait()
            return call.input

        async with Runtime(
            **self.database,
            workers=2,
            model=read_once,
            tools={RECORD.tool: Tool(read, overlap_revisions=True)},
        ) as rt:
            task = await rt.submit(
                self.ctx, "before", grants=[RECORD], limits=ExecutionLimits(max_tool_calls=1)
            )
            try:
                await asyncio.wait_for(entered.wait(), 10)
                await task.steer("after", version=1, replace=True)
                held = await task.wait(states=["waiting"], timeout=10)
                self.assertEqual(
                    held["waiting_on"], [{"kind": "execution_limit", "reason": "max_tool_calls"}]
                )
                self.assertEqual([v for v, _ in operations], [1])
                await task.set_limits(ExecutionLimits(max_tool_calls=2), version=2)
                self.assertEqual((await task.wait(timeout=10))["artifact"], "after")
                self.assertEqual([v for v, _ in operations], [1, 2])
                self.assertIsNone((await task.timing(version=1))["observed_at_ms"])
            finally:
                release.set()
            async with asyncio.timeout(10):
                while (await task.timing(version=1))["observed_at_ms"] is None:
                    await asyncio.sleep(0.01)
            self.assertNotEqual(operations[0][1], operations[1][1])
            self.assertEqual((await task.snapshot())["artifact"], "after")

    async def test_verified_retry_uses_same_quota_unit_and_rechecks_deadline(self):
        attempts = []

        def execute(call):
            attempts.append(call.operation)
            if len(attempts) == 1:
                raise TimeoutError("request did not reach provider")
            return call.input

        async with self.host(read_once, execute, lambda _: Reconciliation.safe_to_retry()) as rt:
            task = await rt.submit(
                self.ctx, "read", grants=[RECORD], limits=ExecutionLimits(max_tool_calls=1)
            )
            pending = await task.wait(states=["waiting"], timeout=10)
            operation = pending["pending_receipts"][0]["operation"]
            await task.set_limits(ExecutionLimits(max_tool_calls=1, deadline_ms=1), version=1)
            await task.recheck(operation)
            held = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(
                held["waiting_on"], [{"kind": "execution_limit", "reason": "deadline"}]
            )
            self.assertEqual(attempts, [operation])
            await task.set_limits(ExecutionLimits(max_tool_calls=1), version=1)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "read")
            self.assertEqual(attempts, [operation, operation])
            self.assertEqual((await rt.metrics())["tool_calls"], 2)
            self.assertEqual(sum(e["kind"] == "dispatched" for e in await task.trace()), 1)
