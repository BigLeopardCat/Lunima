"""Public extension, receipt and scoped history contracts, using the installed wheel."""

import asyncio
import os
import sys
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, NotFound, Reconciliation, Runtime, Tool, ToolRegistry


def decide(task):
    if task["background_check"]:
        return Decision.conclude()
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act(task["goal"], "source", "text")


class ExtensionContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.directory = Path(temporary.name)
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        self.db = {"postgres": url} if url else {"sqlite": self.directory / "state.db"}
        self.ctx = Context("t", str(uuid4()), "conversation", "agent")
        self.grant = Grant("extension.read", "source")

    def runtime(self, tools):
        return Runtime(**self.db, tools=tools, model=decide, workers=2)

    async def test_artifact_policy_validates_synthesis_and_delivery_still_needs_a_receipt(self):
        destination = Grant("text.publish", "outbox")
        sent = []

        def propose(task):
            outputs = [item["output"] for item in task["observations"]]
            if len(outputs) < 2:
                return Decision.act(self.grant.tool, "source", ("a", "b")[len(outputs)])
            if task["goal"] == "publish":
                return Decision.request_delivery(
                    "a+b", "text.publish", "outbox", "a+b", "publish text"
                )
            return Decision.complete("wrong" if task["goal"] == "invalid" else "a+b")

        def validate(task, candidate):
            if candidate != "+".join(item["output"] for item in task["observations"]):
                raise ValueError("candidate must combine both observations")

        def publish(call):
            sent.append((call.operation, call.input))
            return "external-receipt"

        tools = {self.grant.tool: Tool(lambda call: call.input), "text.publish": Tool(publish)}
        async with Runtime(**self.db, model=propose, tools=tools) as runtime:
            task = await runtime.submit(self.ctx, "synthesize", grants=[self.grant])
            self.assertIn("observed tool receipt", (await task.wait(timeout=10))["problem"])
        async with Runtime(**self.db, model=propose, tools=tools, completion=validate) as runtime:
            task = await runtime.submit(self.ctx, "synthesize", grants=[self.grant])
            self.assertEqual((await task.wait(timeout=10))["artifact"], "a+b")
            invalid = await runtime.submit(self.ctx, "invalid", grants=[self.grant])
            self.assertIn("combine both observations", (await invalid.wait(timeout=10))["problem"])
            bypass = await runtime.submit(
                self.ctx, "synthesize", grants=[self.grant], required_delivery=destination
            )
            self.assertIn("approved delivery receipt", (await bypass.wait(timeout=10))["problem"])
            delivery = await runtime.submit(
                self.ctx, "publish", grants=[self.grant], required_delivery=destination
            )
            pending = await delivery.wait(states=["waiting"], timeout=10)
            request = pending["delivery"]["id"]
            self.assertEqual(pending["delivery"]["artifact"], "a+b")
            self.assertEqual(sent, [])
            await delivery.decide(request, allow=True, version=1)
            self.assertEqual((await delivery.wait(timeout=10))["artifact"], "external-receipt")
            self.assertEqual(sent, [(request, "a+b")])

    async def test_custom_policy_preserves_plan_and_private_check_boundaries(self):
        inspected = []

        def propose(task):
            if task["goal"] == "planned" and "plan" not in task:
                return Decision.plan(1, "collect evidence", [{"id": "read", "title": "read"}])
            return Decision.complete("candidate")

        def validate(task, candidate):
            inspected.append((task["id"], candidate))

        async with Runtime(**self.db, model=propose, tools={}, completion=validate) as runtime:
            planned = await runtime.submit(self.ctx, "planned")
            self.assertIn("unfinished steps", (await planned.wait(timeout=10))["problem"])
            await runtime.schedule(
                self.ctx,
                source="source",
                event_id="private",
                due_at_ms=1,
                goal="private",
                background=True,
            )
            async with asyncio.timeout(10):
                while (occurrence := await runtime.occurrence(self.ctx, "source", "private"))[
                    "state"
                ] != "fired":
                    await asyncio.sleep(0.02)
            check = runtime.task(self.ctx, occurrence["task"])
            self.assertIn("background checks", (await check.wait(timeout=10))["problem"])
            self.assertEqual(inspected, [])
            self.assertNotIn(
                check.id, [turn["id"] for turn in (await runtime.history(self.ctx))["turns"]]
            )

    async def test_delayed_policy_cannot_commit_a_superseded_version(self):
        entered, release, returned = asyncio.Event(), asyncio.Event(), asyncio.Event()

        async def validate(task, candidate):
            if task["version"] == 1:
                entered.set()
                await release.wait()
                returned.set()
                raise ValueError("obsolete rejection")
            self.assertEqual(candidate, "new")

        async with Runtime(
            **self.db,
            model=lambda task: Decision.complete(task["goal"]),
            tools={},
            completion=validate,
            workers=2,
        ) as runtime:
            task = await runtime.submit(self.ctx, "old")
            await asyncio.wait_for(entered.wait(), 10)
            try:
                receipt = await asyncio.wait_for(task.steer("new", version=1, replace=True), 3)
                self.assertEqual(receipt["version"], 2)
                self.assertEqual((await task.wait(timeout=10))["artifact"], "new")
            finally:
                release.set()
            await asyncio.wait_for(returned.wait(), 10)
        async with Runtime(**self.db, model=decide, tools={}) as runtime:
            task = runtime.task(self.ctx, task.id)
            snapshot = await task.snapshot()
            self.assertEqual(
                (snapshot["version"], snapshot["state"], snapshot["artifact"]),
                (2, "completed", "new"),
            )
            self.assertNotIn("failed", [event["kind"] for event in await task.events()])

    async def test_controls_release_a_checkpoint_before_dispatch(self):
        calls = []

        def execute(call):
            calls.append(call.operation)
            return "done"

        async with self.runtime({self.grant.tool: Tool(execute)}) as runtime:
            task = await runtime.submit(
                self.ctx, self.grant.tool, grants=[self.grant], pause_before=self.grant.tool
            )
            waiting = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(waiting["waiting_on"][0]["kind"], "before_dispatch")
            await task.set_priority(urgent=True, version=1)
            self.assertTrue((await task.snapshot())["urgent"])
            self.assertEqual(calls, [])
            await task.release(version=1)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "done")
            self.assertEqual(len(calls), 1)

    async def test_installed_extension_requires_explicit_loading_and_grant(self):
        # Create installed distribution metadata exactly as a third-party wheel supplies it.
        metadata = self.directory / "lunima_fixture-1.0.dist-info"
        metadata.mkdir()
        (metadata / "METADATA").write_text(
            "Metadata-Version: 2.1\nName: lunima-fixture\nVersion: 1.0\n"
        )
        (metadata / "entry_points.txt").write_text(
            "[lunima.tools]\nfixture = lunima_extension_fixture:tools\nunused = missing_extension:tools\n"
        )
        (self.directory / "lunima_extension_fixture.py").write_text(
            "from lunima import Tool\ndef tools():\n    return {'extension.read': Tool(lambda call: call.input)}\n"
        )
        sys.path.insert(0, str(self.directory))
        self.addCleanup(sys.path.remove, str(self.directory))
        self.addCleanup(sys.modules.pop, "lunima_extension_fixture", None)
        registry = ToolRegistry()
        registry.load("fixture")
        with self.assertRaises(ValueError):
            registry.include({"extra": Tool(str), "extension.read": Tool(str)})
        self.assertEqual(list(registry), ["extension.read"])
        async with self.runtime(registry) as runtime:
            allowed = await runtime.submit(self.ctx, self.grant.tool, grants=[self.grant])
            denied = await runtime.submit(self.ctx, self.grant.tool)
            missing = await runtime.submit(self.ctx, "removed", grants=[Grant("removed", "source")])
            self.assertEqual((await allowed.wait(timeout=10))["artifact"], "text")
            for task, reason in ((denied, "outside host grant"), (missing, "unavailable")):
                result = await task.wait(timeout=10)
                self.assertEqual(result["state"], "failed")
                self.assertIn(reason, result["problem"])
                self.assertFalse(result.get("pending_receipts"))
                self.assertNotIn("dispatched", [event["kind"] for event in await task.events()])

    async def test_python_timeout_requires_review_and_reuses_original_operation(self):
        calls = []

        async def execute(call):
            calls.append(call.operation)
            if len(calls) == 1:
                raise TimeoutError("read deadline")
            return "verified"

        tools = {
            self.grant.tool: Tool(execute, reconcile=lambda call: Reconciliation.safe_to_retry())
        }
        async with self.runtime(tools) as runtime:
            task = await runtime.submit(self.ctx, self.grant.tool, grants=[self.grant])
            snapshot = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(snapshot["state"], "waiting")
            self.assertIn("read deadline", snapshot["pending_receipts"][0]["evidence"])
            self.assertEqual(len(calls), 1)
            await task.recheck(calls[0])
            self.assertEqual((await task.wait(timeout=10))["artifact"], "verified")
            self.assertEqual(calls, [calls[0], calls[0]])

    async def test_tool_resources_are_exact_frozen_capabilities(self):
        seen = []

        def read(call):
            seen.append(call.resource)
            return call.resource

        def choose(task):
            if task["observations"]:
                return Decision.complete(task["observations"][-1]["output"])
            return Decision.act(self.grant.tool, task["goal"], "")

        names = ["source", "资料/*"]
        tool = Tool(read, resources=names)
        names.append("extra")
        self.assertEqual(tool.resources, frozenset({"source", "资料/*"}))
        with self.assertRaises(TypeError):
            Tool(read, resources="source")
        for invalid in ("", " padded", "a\nb", 123):
            with self.subTest(invalid=invalid), self.assertRaises(ValueError):
                Tool(read, resources=[invalid])

        async with Runtime(**self.db, model=choose, tools={self.grant.tool: tool}) as runtime:
            for resource in ("source", "资料/*", "资料/01", "Source", "extra"):
                task = await runtime.submit(
                    self.ctx, resource, grants=[Grant(self.grant.tool, resource)]
                )
                result = await task.wait(timeout=10)
                if resource in tool.resources:
                    self.assertEqual(result["artifact"], resource)
                else:
                    self.assertEqual(result["state"], "failed")
                    self.assertIn("unavailable", result["problem"])
                    self.assertNotIn("dispatched", [e["kind"] for e in await task.trace()])
            self.assertEqual(seen, ["source", "资料/*"])

    async def test_retired_resource_can_reconcile_but_cannot_redispatch(self):
        calls, lookups = [], []

        def write(call):
            calls.append(call.operation)
            raise TimeoutError("provider did not acknowledge")

        async with self.runtime(
            {self.grant.tool: Tool(write, resources=(self.grant.resource,))}
        ) as runtime:
            task = await runtime.submit(self.ctx, self.grant.tool, grants=[self.grant])
            pending = await task.wait(states=["waiting"], timeout=10)
            operation = pending["pending_receipts"][0]["operation"]

        def reconcile(call):
            lookups.append((call.operation, call.resource))
            return Reconciliation.safe_to_retry()

        async with self.runtime(
            {self.grant.tool: Tool(write, resources=(), reconcile=reconcile)}
        ) as runtime:
            restored = runtime.task(self.ctx, task.id)
            await restored.recheck(operation)
            final = await restored.wait(timeout=10)
            self.assertEqual(final["state"], "failed")
            self.assertIn("unavailable", final["problem"])
            self.assertTrue(lookups)
            self.assertEqual(set(lookups), {(operation, self.grant.resource)})
            self.assertEqual(calls, [operation])
            self.assertEqual(
                [e["operation"] for e in await restored.trace() if e["kind"] == "dispatched"],
                [operation],
            )

    async def test_history_cursor_is_scoped_and_survives_restart_and_new_submissions(self):
        tools = {self.grant.tool: Tool(lambda call: call.task)}
        async with self.runtime(tools) as runtime:
            self.assertEqual(await runtime.history(self.ctx), {"turns": [], "next_before": None})
            tasks = [
                await runtime.submit(self.ctx, self.grant.tool, grants=[self.grant])
                for _ in range(4)
            ]
            await asyncio.gather(*(task.wait(timeout=10) for task in tasks))
            page = await runtime.history(self.ctx, limit=2)
            self.assertEqual([t["id"] for t in page["turns"]], [task.id for task in tasks[2:]])
            self.assertEqual(page["next_before"], tasks[2].id)
            for key in ("tenant", "subject", "conversation", "agent"):
                with self.assertRaises(NotFound):
                    await runtime.history(
                        replace(self.ctx, **{key: "elsewhere"}), before=page["next_before"]
                    )
            await runtime.submit(self.ctx, self.grant.tool, grants=[self.grant])
            await runtime.schedule(
                self.ctx,
                source="test",
                event_id="private",
                due_at_ms=1,
                goal="quiet",
                background=True,
            )
            async with asyncio.timeout(10):
                while (state := await runtime.occurrence(self.ctx, "test", "private"))[
                    "state"
                ] != "fired":
                    await asyncio.sleep(0.02)
            hidden = state["task"]
            with self.assertRaises(NotFound):
                await runtime.history(self.ctx, before=hidden)
        async with self.runtime(tools) as runtime:
            older = await runtime.history(self.ctx, before=page["next_before"], limit=2)
            self.assertEqual(
                [t["artifact"] for t in older["turns"]], [task.id for task in tasks[:2]]
            )
            self.assertIsNone(older["next_before"])
            self.assertNotIn(hidden, [t["id"] for t in (await runtime.history(self.ctx))["turns"]])
