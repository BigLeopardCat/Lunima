"""Exercise the scoped diagnostic projection through the installed SDK and real storage."""

import asyncio
import json
import os
import sqlite3
import tempfile
import unittest
from contextlib import closing
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import ApprovalRule, Context, Decision, Grant, NotFound, Runtime, Tool

FIELDS = {"task", "sequence", "kind", "occurred_at_ms", "version", "operation"}
READ = Grant("private.tool.name", "private-resource-name")


def echo(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act(READ.tool, READ.resource, task["goal"])


class TraceContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.path = Path(temporary.name) / "trace.db"
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        self.db = {"postgres": url} if url else {"sqlite": self.path}
        self.ctx = Context("private-tenant", str(uuid4()), "private-chat", "private-agent")

    def assert_metadata(self, rows, task_id):
        self.assertTrue(rows)
        for row in rows:
            self.assertEqual(set(row), FIELDS)
            self.assertEqual(row["task"], task_id)
            self.assertIsInstance(row["occurred_at_ms"], int)
            self.assertGreater(row["occurred_at_ms"], 1_000_000_000_000)
            self.assertIsInstance(row["version"], int)
            self.assertGreater(row["version"], 0)

    async def test_late_receipt_keeps_original_version_and_can_resume_after_completion(self):
        entered, release = asyncio.Event(), asyncio.Event()
        operations = {}

        async def lookup(call):
            operations[call.version] = call.operation
            self.assertTrue(await call.progress("private-progress-text"))
            if call.version == 1:
                entered.set()
                await release.wait()
                self.assertFalse(await call.progress("private-late-progress"))
            return f"private-output-version-{call.version}"

        tools = {READ.tool: Tool(lookup, overlap_revisions=True)}
        async with Runtime(**self.db, model=echo, tools=tools, workers=2) as runtime:
            task = await runtime.submit(self.ctx, "private-original-goal", grants=[READ])
            try:
                await asyncio.wait_for(entered.wait(), 10)
                await task.steer("private-revision-text", version=1)
                settled = await task.wait(timeout=10)
                self.assertEqual(
                    (settled["version"], settled["artifact"]), (2, "private-output-version-2")
                )
                through_completion = settled["cursor"]
                self.assertEqual(await task.trace(after=through_completion), [])
            finally:
                release.set()
            async with asyncio.timeout(10):
                while not any(
                    e["kind"] == "observed" and e["operation"] == operations[1]
                    for e in await task.trace(after=through_completion)
                ):
                    await asyncio.sleep(0.02)
            rows = await task.trace()
            self.assert_metadata(rows, task.id)
            self.assertEqual([r["sequence"] for r in rows], list(range(1, len(rows) + 1)))
            completed = next(row for row in rows if row["sequence"] == through_completion)
            self.assertEqual(
                (completed["kind"], completed["version"], completed["operation"]),
                ("completed", 2, None),
            )
            self.assertNotEqual(operations[1], operations[2])
            for version, operation in operations.items():
                branch = [r for r in rows if r["operation"] == operation]
                self.assertEqual(
                    [r["kind"] for r in branch], ["dispatched", "progress", "observed"]
                )
                self.assertEqual({r["version"] for r in branch}, {version})
            self.assertEqual(
                [
                    (r["kind"], r["version"], r["operation"])
                    for r in rows
                    if r["sequence"] > through_completion
                ],
                [("observed", 1, operations[1])],
            )
            encoded = json.dumps(rows)
            for marker in ("private", self.ctx.subject, READ.tool, READ.resource):
                self.assertNotIn(marker, encoded)
            # The authorized task event API preserves its result payload.
            self.assertIn("private-output-version-2", json.dumps(await task.events()))
            first = await task.trace(limit=2)
            self.assertEqual(first, rows[:2])
            for dimension in ("tenant", "subject", "conversation", "agent"):
                foreign = runtime.task(replace(self.ctx, **{dimension: "other"}), task.id)
                with self.assertRaises(NotFound):
                    await foreign.trace(after=first[-1]["sequence"], limit=2)
            for after, limit in ((-1, 2), (0, 0), (0, 201)):
                with self.assertRaises(ValueError):
                    await task.trace(after=after, limit=limit)
        async with Runtime(**self.db, model=echo, tools=tools) as runtime:
            restored = runtime.task(self.ctx, task.id)
            pages = list(first)
            while page := await restored.trace(after=pages[-1]["sequence"], limit=2):
                self.assertLessEqual(len(page), 2)
                self.assertGreater(page[0]["sequence"], pages[-1]["sequence"])
                pages.extend(page)
            self.assertEqual(pages, rows)
            self.assertEqual(await restored.trace(after=through_completion), [rows[-1]])

    async def test_human_approval_and_tool_share_an_operation_id(self):
        calls = []

        async def execute(call):
            calls.append(call.operation)
            await call.progress("private-approved-progress")
            return call.input

        async with Runtime(**self.db, model=echo, tools={READ.tool: Tool(execute)}) as runtime:
            await runtime.set_approval_policy(
                self.ctx, [ApprovalRule(READ.tool, READ.resource)], expected_revision=0
            )
            task = await runtime.submit(self.ctx, "private-requires-human-review", grants=[READ])
            held = await task.wait(states=["waiting"], timeout=10)
            request = next(
                w["request"] for w in held["waiting_on"] if w["kind"] == "action_approval"
            )
            initial = await task.trace()
            self.assertEqual(calls, [])
            self.assertEqual(
                [e["kind"] for e in initial if e["operation"] == request],
                ["action_approval_requested"],
            )
            await task.review_action(request, allow=True, version=1)
            self.assertEqual((await task.wait(timeout=10))["state"], "completed")
            trace = await task.trace()
            self.assert_metadata(trace, task.id)
            associated = [r for r in trace if r["operation"] == request]
            self.assertEqual(
                [r["kind"] for r in associated],
                [
                    "action_approval_requested",
                    "action_approved",
                    "dispatched",
                    "progress",
                    "observed",
                ],
            )
            self.assertEqual({r["version"] for r in associated}, {1})
            self.assertEqual(calls, [request])
            self.assertNotIn(self.ctx.subject, json.dumps(associated))
            self.assertNotIn("private", json.dumps(trace))

    async def test_legacy_sqlite_events_keep_unknown_fields_and_resume_the_same_task(self):
        def decide(task):
            if not task.get("input_requests"):
                return Decision.ask("private-legacy-question")
            return echo(task)

        def host():
            return Runtime(
                sqlite=self.path, model=decide, tools={READ.tool: Tool(lambda call: call.input)}
            )

        async with host() as runtime:
            task = await runtime.submit(self.ctx, "private-legacy-goal", grants=[READ])
            held = await task.wait(states=["waiting"], timeout=10)
            request = held["input_requests"][0]["id"]
            old = [(r["sequence"], r["kind"]) for r in await task.events()]
        # Reproduce the old persistent table shape and its actual rows in this private database.
        with closing(sqlite3.connect(self.path)) as db:
            db.execute("PRAGMA foreign_keys=OFF")
            db.executescript("""
                BEGIN;
                CREATE TABLE legacy_events (
                    task TEXT NOT NULL REFERENCES tasks(id), sequence BIGINT NOT NULL,
                    kind TEXT NOT NULL, detail TEXT NOT NULL, PRIMARY KEY(task,sequence));
                INSERT INTO legacy_events SELECT task,sequence,kind,detail FROM events;
                DROP TABLE events;
                ALTER TABLE legacy_events RENAME TO events;
                COMMIT;
            """)
            self.assertEqual(
                [r[1] for r in db.execute("PRAGMA table_info(events)")],
                ["task", "sequence", "kind", "detail"],
            )
        async with host() as runtime:
            restored = runtime.task(self.ctx, task.id)
            before = await restored.trace()
            self.assertEqual([(r["sequence"], r["kind"]) for r in before], old)
            for row in before:
                self.assertEqual(set(row), FIELDS)
                self.assertEqual(row["task"], task.id)
                self.assertEqual(
                    (row["occurred_at_ms"], row["version"], row["operation"]), (None, None, None)
                )
            await restored.reply(request, "private-resume", version=1)
            self.assertEqual((await restored.wait(timeout=10))["state"], "completed")
            after = await restored.trace(after=before[-1]["sequence"])
            self.assert_metadata(after, task.id)
            self.assertEqual({r["version"] for r in after}, {1})
            dispatch = next(r for r in after if r["kind"] == "dispatched")
            observed = next(r for r in after if r["kind"] == "observed")
            self.assertTrue(dispatch["operation"])
            self.assertEqual(observed["operation"], dispatch["operation"])
            self.assertEqual(await restored.trace(), before + after)
