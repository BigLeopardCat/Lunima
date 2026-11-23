"""Exercise a host restart with pending checkpoints using an installed Lunima wheel."""

import asyncio
import os
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, Runtime, Tool


class HostCheckpoint(unittest.IsolatedAsyncioTestCase):
    async def test_restart_preserves_the_proposal_and_releases_the_worker(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        database = (
            {"postgres": url} if url else {"sqlite": Path(temporary.name) / "tasks.db"}
        )
        ctx = Context("test", str(uuid4()), "main", "agent")
        grant = Grant("record.write", "work")
        entered, finish = asyncio.Event(), asyncio.Event()
        calls = []

        async def write(call):
            calls.append((call.operation, call.input))
            if call.input == "old/sibling":
                entered.set()
                await finish.wait()
            return call.input

        def host(planner):
            def decide(task):
                if task["observations"]:
                    return Decision.complete(task["observations"][-1]["output"])
                return Decision.act(
                    grant.tool, grant.resource, f"{planner}/{task['goal']}"
                )

            return Runtime(
                **database, workers=1, model=decide, tools={grant.tool: Tool(write)}
            )

        async with host("old") as runtime:
            held, withdrawn = await asyncio.gather(
                *(
                    runtime.submit(ctx, goal, grants=[grant], pause_before=grant.tool)
                    for goal in ("held", "withdrawn")
                )
            )
            for task in (held, withdrawn):
                paused = await task.wait(states=["waiting"], timeout=10)
                self.assertEqual(paused["waiting_on"][0]["kind"], "before_dispatch")
            self.assertEqual(calls, [])
            sibling = await runtime.submit(
                replace(ctx, conversation="other"), "sibling", grants=[grant]
            )
            try:
                await asyncio.wait_for(entered.wait(), 10)
                await asyncio.wait_for(held.set_priority(urgent=True, version=1), 10)
            finally:
                finish.set()
            self.assertEqual(
                (await sibling.wait(timeout=10))["artifact"], "old/sibling"
            )

        async with host("new") as runtime:
            resumed = runtime.task(ctx, held.id)
            cancelled = runtime.task(ctx, withdrawn.id)
            self.assertEqual(
                (await resumed.snapshot())["waiting_on"][0]["kind"], "before_dispatch"
            )
            self.assertEqual((await cancelled.snapshot())["state"], "waiting")
            await cancelled.cancel(version=1)
            receipts = await asyncio.gather(
                *(
                    resumed.release(version=1, command_id="resume-once")
                    for _ in range(2)
                )
            )
            self.assertEqual(receipts[0], receipts[1])
            self.assertEqual((await resumed.wait(timeout=10))["artifact"], "old/held")
            self.assertEqual((await cancelled.snapshot())["state"], "cancelled")
            kinds = [event["kind"] for event in await resumed.trace()]
            for kind in ("before_dispatch", "released", "dispatched"):
                self.assertEqual(kinds.count(kind), 1, kind)
            self.assertNotIn(
                "dispatched", [event["kind"] for event in await cancelled.trace()]
            )
            self.assertEqual([value for _, value in calls], ["old/sibling", "old/held"])
            self.assertNotEqual(calls[0][0], calls[1][0])


if __name__ == "__main__":
    unittest.main()
