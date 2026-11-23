"""Source ownership, corrections, forgetting, exact grants and the model evidence budget."""

import json
import os
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import (
    CollectionScope,
    Conflict,
    Context,
    ContextPolicy,
    Decision,
    Grant,
    Passage,
    RetrievalRequest,
    Runtime,
    Tool,
)
from lunima.retrieval import PostgresPassages

READ = Grant("test.read", "test")


class ContextContracts(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        dsn = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        self.database = {"postgres": dsn} if dsn else {"sqlite": Path(temporary.name) / "test.db"}
        self.ctx = Context(str(uuid4()), "user", "first", "agent")
        self.snapshots = {}

    def runtime(self, policy):
        def model(task):
            self.snapshots[task["id"]] = task
            if task["observations"]:
                return Decision.complete(task["observations"][-1]["output"])
            return Decision.act(READ.tool, READ.resource, task["goal"])

        return Runtime(
            **self.database,
            model=model,
            tools={READ.tool: Tool(lambda c: c.input)},
            context_policy=policy,
        )

    async def turn(self, rt, ctx, goal, *grants):
        task = await rt.submit(ctx, goal, grants=[READ, *grants])
        result = await task.wait(timeout=10)
        self.assertEqual(result["artifact"], goal)
        return task.id, self.snapshots[task.id]["context_items"]

    async def test_current_memory_in_other_chat_with_correction_forgetting_and_isolation(self):
        ctx = self.ctx
        second = replace(ctx, conversation="second")
        grant = Grant("memory.recall", "preferences")
        async with self.runtime(ContextPolicy()) as rt:
            source, _ = await self.turn(rt, ctx, "confirm preference")
            fields = dict(source_task=source, topic="preferences", key="tone")
            await rt.change_memory(ctx, **fields, expected_revision=0, value="formal")
            task, items = await self.turn(rt, second, "recall", grant)
            self.assertNotIn("memories", self.snapshots[task])
            self.assertEqual(
                items,
                [
                    {
                        "kind": "memory",
                        "source": source,
                        "location": "preferences/tone",
                        "revision": 1,
                        "conversation": ctx.conversation,
                        "text": "formal",
                    }
                ],
            )
            for field in ["tenant", "subject", "agent"]:
                _, items = await self.turn(
                    rt, replace(second, **{field: str(uuid4())}), "recall", grant
                )
                self.assertEqual(items, [])
            self.assertEqual((await self.turn(rt, second, "no permission"))[1], [])
            self.assertEqual(
                (await self.turn(rt, second, "other topic", Grant("memory.recall", "x")))[1], []
            )
            await rt.change_memory(ctx, **fields, expected_revision=1, value="informal")
            _, items = await self.turn(rt, second, "corrected", grant)
            self.assertEqual([(i["revision"], i["text"]) for i in items], [(2, "informal")])
            await rt.change_memory(ctx, **fields, expected_revision=2, value=None)
        async with self.runtime(ContextPolicy()) as rt:
            self.assertEqual((await self.turn(rt, second, "after restart", grant))[1], [])
            self.assertEqual(await rt.memory_revision(ctx, "preferences", "tone"), 3)
            with self.assertRaises(Conflict):
                await rt.change_memory(ctx, **fields, expected_revision=1, value="obsolete")

    async def test_retriever_scope_citations_budget_and_history(self):
        ctx = self.ctx
        calls = []
        scope = CollectionScope.for_context(ctx, "manual")
        doc = Passage(scope, "manual.md", "lines 1–3", 7, "当前答复")

        async def retrieve(request):
            calls.append(request)
            return [
                *(
                    replace(doc, scope=replace(scope, **{field: "elsewhere"}), text="denied")
                    for field in ["tenant", "subject", "agent", "collection"]
                ),
                replace(doc, location="long", text="大" * 200),
                doc,
                doc,
            ]

        async with self.runtime(ContextPolicy(retriever=retrieve, max_bytes=220)) as rt:
            original, _ = await self.turn(rt, ctx, "source turn")
            self.assertEqual(
                (await self.turn(rt, ctx, "wrong history", Grant("context.history", "second")))[1],
                [],
            )
            _, items = await self.turn(
                rt, ctx, "show cited passage", Grant("context.retrieve", "manual")
            )
            self.assertEqual(
                items,
                [
                    {
                        "kind": "passage",
                        "source": "manual.md",
                        "location": "lines 1–3",
                        "collection": "manual",
                        "revision": 7,
                        "text": "当前答复",
                    }
                ],
            )
            self.assertEqual(calls[-1].collections, ("manual",))
            self.assertEqual(calls[-1].query, "show cited passage")
            self.assertTrue(all(c.context == ctx for c in calls))
            self.assertLessEqual(
                len(json.dumps(items, ensure_ascii=False, separators=(",", ":")).encode()), 220
            )
            previous = len(calls)
            _, items = await self.turn(
                rt, ctx, "show history", Grant("context.history", ctx.conversation)
            )
            self.assertEqual(len(calls), previous)
            self.assertTrue(items)
            self.assertTrue(
                all(i["kind"] == "history" and i["conversation"] == ctx.conversation for i in items)
            )
            self.assertTrue(all(i["text"] != "show history" for i in items))
            second = replace(ctx, conversation="new")
            _, items = await self.turn(rt, second, "first in new", Grant("context.history", "new"))
            self.assertEqual(items, [])
            self.assertNotEqual(original, "")


@unittest.skipUnless(os.environ.get("LUNIMA_RETRIEVAL_TEST_URL"), "needs a pgvector test database")
class PostgresIndexContracts(unittest.TestCase):
    def test_scoped_correction_idempotency_and_tombstone_on_both_indexes(self):
        def encode(texts, *, query):
            return [[1.0, 0.5] if "maple" in text else [0.5, 1.0] for text in texts]

        index = PostgresPassages(
            os.environ["LUNIMA_RETRIEVAL_TEST_URL"], encoder=encode, encoder_id="test-fixture-v1"
        )
        index.initialize()
        ctx = Context(str(uuid4()), "u", "chat", "a")
        scope = CollectionScope.for_context(ctx, "manual")
        source = "manual.md"
        request = RetrievalRequest(ctx, ("manual",), "maple", 5)
        index.replace(scope, source, 1, {"section one": "maple leaf"})
        index.replace(scope, source, 1, {"section one": "maple leaf"})
        for field in ["tenant", "subject", "agent", "collection"]:
            index.replace(
                replace(scope, **{field: "other"}), source, 1, {"private": "maple elsewhere"}
            )
        for search in [index.lexical, index.vector]:
            self.assertEqual(
                search(request), [Passage(scope, source, "section one", 1, "maple leaf")]
            )
            self.assertEqual(search(replace(request, collections=())), [])
        with self.assertRaises(Conflict):
            index.replace(scope, source, 1, {"same revision": "changed"})
        index.replace(scope, source, 2, {"section two": "orchid flower"})
        self.assertEqual(index.lexical(request), [])
        for search in [index.lexical, index.vector]:
            self.assertEqual(
                search(replace(request, query="orchid")),
                [Passage(scope, source, "section two", 2, "orchid flower")],
            )
        index.replace(scope, source, 3, {})
        with self.assertRaises(Conflict):
            index.replace(scope, source, 2, {"section two": "orchid flower"})
        for search in [index.lexical, index.vector]:
            self.assertEqual(search(replace(request, query="orchid")), [])
