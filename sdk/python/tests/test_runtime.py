"""Contracts exercised against the installed wheel and its bundled native process."""

import asyncio
import os
import tempfile
import time
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import Conflict, Context, Decision, Grant, NotFound, Peer, Reconciliation, Runtime, Tool

READ = Grant("record.read", "tickets")


def choose(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act(READ.tool, READ.resource, task["goal"])


class RuntimeContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        self.database = {"postgres": url} if url else {"sqlite": Path(temporary.name) / "工作区.db"}
        self.ctx = Context("test", str(uuid4()), "tickets", "triage")

    def host(self, execute, *, model=choose, workers=2, overlap=True, reconcile=None):
        return Runtime(
            **self.database,
            model=model,
            workers=workers,
            tools={READ.tool: Tool(execute, overlap, reconcile)},
        )

    async def test_runtime_ownership_survives_concurrent_open_and_close(self):
        runtime = self.host(lambda call: call.input)
        opened = await asyncio.gather(
            runtime.__aenter__(), runtime.__aenter__(), return_exceptions=True
        )
        try:
            self.assertEqual(sum(item is runtime for item in opened), 1)
            self.assertEqual(sum(isinstance(item, RuntimeError) for item in opened), 1)
            task = await runtime.submit(self.ctx, "status", grants=[READ])
            self.assertEqual((await task.wait(timeout=10))["artifact"], "status")
        finally:
            await asyncio.gather(runtime.close(), runtime.close())
        async with runtime:
            self.assertEqual(
                (await runtime.task(self.ctx, task.id).snapshot())["artifact"], "status"
            )

    async def test_timer_restarts_with_its_plan_and_releases_the_only_slot(self):
        due = int(time.time() * 1000) + 3500
        calls = []

        def model(task):
            if not task["observations"]:
                return Decision.act(READ.tool, READ.resource, task["goal"])
            if task["goal"] == "pause" and task["version"] == 1:
                if not task.get("plan"):
                    return Decision.plan(
                        1,
                        "Keep the first receipt",
                        [
                            {
                                "id": "read",
                                "title": "Read the record",
                                "after": [],
                                "evidence": {"kind": "observation", "index": 0},
                            }
                        ],
                    )
                if not task.get("timers"):
                    return Decision.wait_until("resume", due)
                self.assertGreaterEqual(task["timers"][0]["elapsed_at_ms"], due)
            return Decision.complete(task["observations"][-1]["output"])

        def execute(call):
            calls.append((call.task, call.version))
            return call.input

        async with self.host(execute, model=model, workers=1) as rt:
            held, cancelled, changed = await asyncio.gather(
                *(rt.submit(self.ctx, "pause", grants=[READ]) for _ in range(3))
            )
            for task in (held, cancelled, changed):
                parked = await task.wait(states=["waiting"], timeout=10)
                self.assertIn(
                    {"kind": "timer", "key": "resume", "due_at_ms": due}, parked["waiting_on"]
                )
            sibling = await rt.submit(self.ctx, "second", grants=[READ])
            self.assertEqual((await sibling.wait(timeout=10))["artifact"], "second")
            await cancelled.cancel(version=1)
            await changed.steer("new goal", version=1, replace=True)
            self.assertEqual((await changed.wait(timeout=10))["artifact"], "new goal")
            self.assertIsNone((await held.snapshot())["timers"][0]["elapsed_at_ms"])
        await asyncio.sleep(max(0, due / 1000 - time.time()) + 0.05)
        async with self.host(execute, model=model, workers=1) as rt:
            held = rt.task(self.ctx, held.id)
            result = await held.wait(timeout=10)
            self.assertEqual(
                (result["version"], result["plan"]["revision"], result["artifact"]), (1, 1, "pause")
            )
            self.assertEqual(calls.count((held.id, 1)), 1)
            for task, expected in ((held, 1), (cancelled, 0), (changed, 0)):
                events = await rt.task(self.ctx, task.id).trace()
                self.assertEqual(sum(e["kind"] == "timer_elapsed" for e in events), expected)
                self.assertEqual(sum(e["kind"] == "timer_withdrawn" for e in events), 1 - expected)

    async def test_revision_overlaps_and_old_result_stays_historical(self):
        started, release, second_started = asyncio.Event(), asyncio.Event(), asyncio.Event()
        original_operation = []

        async def lookup(call):
            if call.version == 1:
                original_operation.append(call.operation)
                self.assertTrue(await call.progress("reading"))
                started.set()
                await release.wait()
                self.assertFalse(await call.progress("stale progress"))
                return "stale result"
            self.assertFalse(release.is_set())
            second_started.set()
            return call.input

        async with self.host(lookup) as rt:
            task = await rt.submit(self.ctx, "find tickets", grants=[READ], command_id="create")
            self.assertEqual(
                (await rt.submit(self.ctx, "find tickets", grants=[READ], command_id="create")).id,
                task.id,
            )
            await asyncio.wait_for(started.wait(), 10)
            self.assertEqual((await task.snapshot())["progress"], "reading")
            receipt = await task.steer("only open ones", version=1, command_id="new-scope")
            self.assertEqual(receipt["steering"]["in_flight"], 1)
            self.assertEqual(
                await task.steer("only open ones", version=1, command_id="new-scope"), receipt
            )
            result = await task.wait(timeout=10)
            self.assertEqual(
                (result["version"], result["artifact"]), (2, "find tickets\n\nonly open ones")
            )
            self.assertTrue(second_started.is_set())
            self.assertFalse(release.is_set())
            release.set()
            async with asyncio.timeout(10):
                while not any(
                    e["kind"] == "observed" and original_operation[0] in e["detail"]
                    for e in await task.events()
                ):
                    await asyncio.sleep(0.02)
            with self.assertRaises(NotFound):
                await rt.task(replace(self.ctx, subject="somebody-else"), task.id).snapshot()
            all_events = [e async for e in task.stream()]
            cursor = all_events[1]["sequence"]
            self.assertEqual([e async for e in task.stream(after=cursor)], all_events[2:])
            self.assertEqual((await task.snapshot())["artifact"], result["artifact"])

        async with self.host(lookup) as rt:
            self.assertEqual(
                (await rt.task(self.ctx, task.id).snapshot())["artifact"], result["artifact"]
            )

    async def test_cancel_during_overlap_and_ack_with_all_workers_busy(self):
        entered = {k: asyncio.Event() for k in ("one", "two")}
        release = {k: asyncio.Event() for k in entered}

        async def lookup(call):
            if call.input in entered:
                entered[call.input].set()
                await release[call.input].wait()
            return call.input

        async with self.host(lookup) as rt:
            a, b = await asyncio.gather(
                rt.submit(self.ctx, "one", grants=[READ]),
                rt.submit(replace(self.ctx, conversation="other"), "two", grants=[READ]),
            )
            await asyncio.wait_for(asyncio.gather(*(gate.wait() for gate in entered.values())), 10)
            receipt = await a.steer("latest", version=1, replace=True)
            self.assertEqual(receipt["version"], 2)
            self.assertFalse(any(e.is_set() for e in release.values()))
            await b.cancel(version=1)
            release["two"].set()
            self.assertEqual((await a.wait(timeout=10))["artifact"], "latest")
            self.assertEqual((await b.snapshot())["state"], "cancelled")
            release["one"].set()

    async def test_persisted_write_reconciles_in_the_next_python_host(self):
        applied = asyncio.Event()
        ledger = {}

        async def write(call):
            self.assertNotIn(call.operation, ledger)
            ledger[call.operation] = "recorded externally"
            applied.set()
            await asyncio.Event().wait()

        async with self.host(write, overlap=False) as rt:
            task = await rt.submit(self.ctx, "register", grants=[READ])
            await asyncio.wait_for(applied.wait(), 10)

        def reconcile(call):
            return Reconciliation.applied(ledger[call.operation])

        async with self.host(write, overlap=False, reconcile=reconcile) as rt:
            result = await rt.task(self.ctx, task.id).wait(timeout=10)
            self.assertEqual(result["artifact"], "recorded externally")
            self.assertEqual(len(ledger), 1)

    async def test_24_conversations_share_four_bounded_slots(self):
        full, release = asyncio.Event(), asyncio.Event()
        active, peak = 0, 0

        async def lookup(call):
            nonlocal active, peak
            active += 1
            peak = max(active, peak)
            if active == 4:
                full.set()
            try:
                await release.wait()
                return call.context.subject
            finally:
                active -= 1

        async with self.host(lookup, workers=4) as rt:
            users = [replace(self.ctx, subject=str(uuid4())) for _ in range(24)]
            tasks = await asyncio.gather(
                *(rt.submit(ctx, "look up my ticket", grants=[READ]) for ctx in users)
            )
            await asyncio.wait_for(full.wait(), 10)
            self.assertEqual(len({task.id for task in tasks}), 24)
            self.assertEqual(active, 4)
            release.set()
            finished = await asyncio.gather(*(task.wait(timeout=30) for task in tasks))
            self.assertEqual(peak, 4)
            self.assertEqual(
                [task["artifact"] for task in finished], [ctx.subject for ctx in users]
            )

    async def test_superseded_write_is_checked_on_restart_and_never_replayed(self):
        applied, consulted = asyncio.Event(), asyncio.Event()
        ledger = {}
        result_visible = False

        async def execute(call):
            if call.version == 1:
                self.assertFalse(ledger)
                ledger[call.operation] = "original write"
                applied.set()
                await asyncio.Event().wait()
            return call.input

        async def reconcile(call):
            consulted.set()
            if result_visible:
                return Reconciliation.applied(ledger[call.operation])
            return Reconciliation.unknown("receipt not visible yet")

        async with self.host(execute, overlap=False) as rt:
            task = await rt.submit(self.ctx, "first write", grants=[READ])
            await asyncio.wait_for(applied.wait(), 10)
            receipt = await task.steer("new goal", version=1, replace=True)
            self.assertEqual(receipt["state"], "waiting")

        async with self.host(execute, overlap=False, reconcile=reconcile) as rt:
            task = rt.task(self.ctx, task.id)
            async with asyncio.timeout(10):
                while not any(
                    p.get("evidence") for p in (await task.snapshot()).get("pending_receipts", [])
                ):
                    await asyncio.sleep(0.02)
            self.assertTrue(consulted.is_set())
            result_visible = True
            await task.recheck(next(iter(ledger)))
            self.assertEqual((await task.wait(timeout=10))["artifact"], "new goal")
            self.assertEqual(len(ledger), 1)

    async def test_python_model_coordinates_and_recalls_confirmed_memory(self):
        async def coordinate(task):
            if task["observations"]:
                if task["background_check"]:
                    return Decision.conclude(
                        finding="open", message="One open ticket", observation=0
                    )
                return Decision.complete(task["observations"][-1]["output"])
            if task["goal"] == "coordinate":
                if not task.get("delegates"):
                    return Decision.delegate(
                        [{"agent": "reviewer", "conversation": "review", "question": "check"}]
                    )
                return Decision.act(READ.tool, READ.resource, task["delegates"][0]["reply"])
            evidence = next(
                (m["value"] for m in task.get("memories", []) if m["key"] == "format"), task["goal"]
            )
            return Decision.act(READ.tool, READ.resource, evidence)

        async with self.host(lambda call: call.input, model=coordinate) as rt:
            task = await rt.submit(
                self.ctx, "coordinate", grants=[READ], peers=[Peer("review", "reviewer", [READ])]
            )
            result = await task.wait(timeout=10)
            self.assertEqual(result["artifact"], "check")
            self.assertEqual(result["delegates"][0]["state"], "completed")
            edit = dict(
                source_task=task.id,
                topic="preferences",
                key="format",
                value="short",
                expected_revision=0,
            )
            self.assertEqual(await rt.change_memory(self.ctx, **edit), 1)
            with self.assertRaises(Conflict):
                await rt.change_memory(self.ctx, **edit)
            other = replace(self.ctx, conversation="next")
            recalled = await rt.submit(
                other, "read preference", grants=[READ, Grant("memory.recall", "preferences")]
            )
            self.assertEqual((await recalled.wait(timeout=10))["artifact"], "short")
            self.assertEqual((await rt.memories(other, "preferences"))[0]["source_task"], task.id)
            await rt.change_memory(self.ctx, **{**edit, "value": None, "expected_revision": 1})
            self.assertEqual(await rt.memories(other, "preferences"), [])
            self.assertEqual(await rt.memory_revision(other, "preferences", "format"), 2)
            await rt.schedule(
                self.ctx,
                source="tickets",
                event_id="check-once",
                due_at_ms=int(time.time() * 1000),
                goal="lookup",
                grants=[READ, Grant("conversation.notify", self.ctx.conversation)],
                background=True,
            )
            async with asyncio.timeout(10):
                while not any(e["kind"] == "finding_published" for e in await rt.inbox(self.ctx)):
                    await asyncio.sleep(0.025)
            self.assertEqual(
                (await rt.occurrence(self.ctx, "tickets", "check-once"))["state"], "fired"
            )

    async def test_append_replans_while_delegated_conversation_is_still_working(self):
        started, release = asyncio.Event(), asyncio.Event()

        async def model(task):
            if task["context"]["agent"] == "reviewer" or task["observations"]:
                return choose(task)
            if not task.get("delegates"):
                return Decision.delegate(
                    [{"agent": "reviewer", "conversation": "review", "question": "read invoice"}]
                )
            peer = task["delegates"][0]
            plan = task.get("plan")
            step = {"id": "review", "title": "Check the revised limit", "after": []}
            if plan is None:
                return Decision.plan(1, task["goal"], [step])
            if peer["state"] != "completed":
                return Decision.await_peers()
            if plan["revision"] == 1:
                return Decision.plan(
                    2,
                    "review arrived",
                    [{**step, "evidence": {"kind": "peer", "task": peer["task"]}}],
                )
            return Decision.act(READ.tool, READ.resource, "revised: " + peer["reply"])

        async def lookup(call):
            if call.context.agent == "reviewer":
                started.set()
                await release.wait()
            return call.input

        async with self.host(lookup, model=model) as rt:
            task = await rt.submit(
                self.ctx, "check", grants=[READ], peers=[Peer("review", "reviewer", [READ])]
            )
            await asyncio.wait_for(started.wait(), 10)
            receipt = await task.steer("apply the new limit", version=1)
            self.assertEqual(receipt["steering"]["retained_peers"], 1)
            revised = await task.wait(states=["waiting"], timeout=10)
            self.assertIn("apply the new limit", revised["plan"]["reason"])
            self.assertIn("peer_replies", [reason["kind"] for reason in revised["waiting_on"]])
            self.assertFalse(release.is_set())
            release.set()
            result = await task.wait(timeout=10)
            self.assertEqual(result["artifact"], "revised: read invoice")
            plans = await task.plan_history(version=2)
            self.assertEqual([plan["revision"] for plan in plans], [1, 2])
            self.assertEqual(
                plans[1]["steps"][0]["evidence"]["task"], result["delegates"][0]["task"]
            )


if __name__ == "__main__":
    unittest.main()
