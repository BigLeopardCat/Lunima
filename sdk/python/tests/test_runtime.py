"""Contracts exercised against the installed wheel and its bundled native process."""

import asyncio
import json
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

    async def test_conversation_directory_is_scoped_and_stable_across_later_turns(self):
        first, second = self.ctx, replace(self.ctx, conversation="travel")
        async with self.host(lambda call: call.input) as rt:
            await rt.submit(first, "first chat title", grants=[READ])
            for outsider in (
                replace(first, tenant="another-tenant"),
                replace(first, subject=first.subject + "-other"),
                replace(first, agent="another-agent"),
            ):
                await rt.submit(
                    replace(outsider, conversation="private"),
                    "private unrelated title",
                    grants=[READ],
                )
            opening = await rt.submit(second, "second chat title", grants=[READ])
            await opening.wait(timeout=10)
            newest = await rt.conversations(first, limit=1)
            [entry] = newest["conversations"]
            self.assertEqual(set(entry), {"conversation", "title", "state"})
            self.assertEqual(
                (entry["conversation"], entry["title"]), ("travel", "second chat title")
            )
            self.assertEqual(newest["next_before"], second.conversation)
            later = await rt.submit(
                second,
                "other turn content should stay private",
                grants=[READ],
                pause_before=READ.tool,
            )
            await later.wait(states=["waiting"], timeout=10)
            self.assertEqual(
                (await rt.conversations(first, limit=1))["conversations"][0],
                {"conversation": "travel", "title": "second chat title", "state": "waiting"},
            )
            await later.cancel(version=1)
            await rt.submit(replace(first, conversation="newest"), "new chat", grants=[READ])
            older = await rt.conversations(first, before=newest["next_before"], limit=1)
            self.assertIsNone(older["next_before"])
            self.assertEqual([e["title"] for e in older["conversations"]], ["first chat title"])
            self.assertNotIn("unrelated", repr(await rt.conversations(first)))
            for inaccessible in ("private", "unknown-room"):
                self.assertEqual(
                    await rt.conversations(first, before=inaccessible),
                    {"conversations": [], "next_before": None},
                )
            with self.assertRaises(ValueError):
                await rt.conversations(first, limit=101)

    async def test_conversation_directory_preserves_opening_title_after_steering(self):
        opening = "🌙" * 80 + " omitted from the title"
        async with self.host(lambda _: "result", model=lambda _: Decision.ask("Clarify")) as rt:
            task = await rt.submit(self.ctx, opening, grants=[READ])
            await task.wait(states=["waiting"], timeout=10)
            await task.steer("private correction", version=1, replace=True)
            await task.wait(states=["waiting"], timeout=10)
            await task.cancel(version=2)
        async with self.host(lambda _: "result") as rt:
            self.assertEqual(
                (await rt.conversations(self.ctx))["conversations"],
                [{"conversation": self.ctx.conversation, "title": "🌙" * 80, "state": "cancelled"}],
            )

    async def test_conversation_directory_privacy_during_publication(self):
        entered, publish = asyncio.Event(), asyncio.Event()
        background = replace(self.ctx, conversation="research")

        async def lookup(call):
            if call.input == "Private background instructions":
                entered.set()
                await publish.wait()
            return call.input

        def model(task):
            if task["background_check"] and task["observations"]:
                return Decision.conclude(finding="update", message="Public finding", observation=0)
            return choose(task)

        async with self.host(lookup, model=model) as rt:
            await rt.submit(self.ctx, "Oldest room", grants=[READ])
            await rt.schedule(
                background,
                source="probe",
                event_id="check",
                due_at_ms=0,
                goal="Private background instructions",
                grants=[READ, Grant("conversation.notify", background.conversation)],
                background=True,
            )
            try:
                await asyncio.wait_for(entered.wait(), 10)
                await rt.submit(replace(self.ctx, conversation="latest"), "Newest", grants=[READ])
                page = await rt.conversations(self.ctx, limit=1)
                self.assertEqual(page["next_before"], "latest")
                self.assertEqual(
                    [e["title"] for e in (await rt.conversations(self.ctx))["conversations"]],
                    ["Newest", "Oldest room"],
                )
                self.assertEqual(
                    (await rt.conversations(self.ctx, before=background.conversation))[
                        "conversations"
                    ],
                    [],
                )
                await rt.submit(background, "Visible question in research", grants=[READ])
                page = await rt.conversations(self.ctx, limit=2)
                self.assertEqual(
                    [e["conversation"] for e in page["conversations"]],
                    ["latest", background.conversation],
                )
            finally:
                publish.set()
            async with asyncio.timeout(10):
                while not any(e["kind"] == "finding_published" for e in await rt.inbox(background)):
                    await asyncio.sleep(0.025)
            older = await rt.conversations(self.ctx, before=page["next_before"])
            self.assertEqual([e["title"] for e in older["conversations"]], ["Oldest room"])
            self.assertEqual(
                [e["title"] for e in (await rt.conversations(self.ctx))["conversations"]],
                ["Newest", "Public finding", "Oldest room"],
            )

    async def test_conversation_message_arrives_while_recipient_is_busy(self):
        recipient = replace(self.ctx, conversation="permanent-room")
        entered, release = asyncio.Event(), asyncio.Event()
        send = Grant("conversation.send", "owner-directed")
        text = "晚上好！"
        body = {"destination": recipient.conversation, "text": text}
        calls = []

        def model(task):
            if task["observations"]:
                return Decision.complete(task["observations"][0]["output"])
            if task["goal"] == "send":
                return Decision.act(send.tool, send.resource, json.dumps(body))
            return choose(task)

        async def lookup(call):
            entered.set()
            await release.wait()
            return call.input

        async def deliver(call):
            calls.append(call)

            async def write():
                return await rt.send_conversation_message(
                    call.context, call.task, operation=call.operation, version=call.version, **body
                )

            first, second = await asyncio.gather(write(), write())
            self.assertEqual(first, second)
            return first

        tools = {READ.tool: Tool(lookup), send.tool: Tool(deliver)}
        async with Runtime(**self.database, model=model, tools=tools, workers=2) as rt:
            busy = await rt.submit(recipient, "independent work", grants=[READ])
            try:
                await asyncio.wait_for(entered.wait(), 10)
                task = await rt.submit(self.ctx, "send", grants=[send], command_id="greet")
                turn = (await task.wait(timeout=10))["artifact"]
                self.assertEqual((await busy.snapshot())["state"], "running")
                existing, received = (await rt.history(recipient))["turns"]
                self.assertEqual(existing["id"], busy.id)
                self.assertEqual(
                    (received["id"], received["origin"], received["goal"], received["state"]),
                    (turn, "message", text, "completed"),
                )
                self.assertEqual(received["source_conversation"], self.ctx.conversation)
                self.assertGreater(received["received_at_ms"], 0)
            finally:
                release.set()
            self.assertEqual((await busy.wait(timeout=10))["artifact"], "independent work")

        async with Runtime(**self.database, model=model, tools=tools) as rt:
            self.assertEqual(
                (await rt.submit(self.ctx, "send", grants=[send], command_id="greet")).id, task.id
            )
            [call] = calls
            self.assertEqual(
                await rt.conversation_message_receipt(self.ctx, task.id, operation=call.operation),
                turn,
            )
            with self.assertRaises(NotFound):
                await rt.conversation_message_receipt(recipient, task.id, operation=call.operation)
            with self.assertRaises(NotFound):
                await rt.change_memory(
                    recipient,
                    source_task=turn,
                    topic="preferences",
                    key="greeting",
                    expected_revision=0,
                    value=text,
                )
            self.assertEqual((await rt.history(recipient))["turns"][-1], received)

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
        calls = []
        deadlines = {}
        delay_ms = {"wait for control": 3_600_000, "pause": 3500}

        def model(task):
            if not task["observations"]:
                return Decision.act(READ.tool, READ.resource, task["goal"])
            if task["goal"] in delay_ms and task["version"] == 1:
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
                    due = int(time.time() * 1000) + delay_ms[task["goal"]]
                    deadlines[task["id"]] = due
                    return Decision.wait_until("resume", due)
                self.assertGreaterEqual(task["timers"][0]["elapsed_at_ms"], deadlines[task["id"]])
            return Decision.complete(task["observations"][-1]["output"])

        def execute(call):
            calls.append((call.task, call.version))
            return call.input

        async def park(rt, goal):
            task = await rt.submit(self.ctx, goal, grants=[READ])
            parked = await task.wait(states=["waiting"], timeout=10)
            self.assertIn(
                {"kind": "timer", "key": "resume", "due_at_ms": deadlines[task.id]},
                parked["waiting_on"],
            )
            return task

        async with self.host(execute, model=model, workers=1) as rt:
            cancelled, changed = await asyncio.gather(
                park(rt, "wait for control"), park(rt, "wait for control")
            )
            sibling = await rt.submit(self.ctx, "second", grants=[READ])
            self.assertEqual((await sibling.wait(timeout=10))["artifact"], "second")
            await cancelled.cancel(version=1)
            await changed.steer("new goal", version=1, replace=True)
            self.assertEqual((await changed.wait(timeout=10))["artifact"], "new goal")
            # Start the short clock after admission and control tests, just before shutdown.
            held = await park(rt, "pause")
            self.assertIsNone((await held.snapshot())["timers"][0]["elapsed_at_ms"])
        await asyncio.sleep(max(0, deadlines[held.id] / 1000 - time.time()) + 0.05)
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
