"""Consent, evidence, and delivery decisions through the installed host interface."""

import asyncio
import os
import tempfile
import time
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import (
    Conflict,
    ContactPolicy,
    Context,
    Decision,
    Grant,
    Interest,
    NotFound,
    QuietHours,
    Runtime,
    Tool,
)


READ = Grant("catalog.read", "public")
TOPIC = "updates"


def decide(task):
    if not task["observations"]:
        return Decision.act(READ.tool, READ.resource, "latest")
    output = task["observations"][0]["output"]
    if output == "unchanged":
        return Decision.conclude()
    # Different model-generated names must still deduplicate identical tool evidence.
    return Decision.conclude(finding=task["id"], message=output, observation=0)


class InitiativeContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        self.store = {"postgres": url} if url else {"sqlite": Path(temp.name) / "test.db"}
        self.ctx = Context("fixture", str(uuid4()), "personal", "researcher")
        self.interest = Interest("Check the public catalog for relevant changes", [READ])
        self.evidence = "release 1"

    def host(self, lookup=None):
        return Runtime(
            **self.store,
            model=decide,
            tools={READ.tool: Tool(lookup or (lambda _: self.evidence), True)},
            workers=2,
        )

    async def schedule(self, rt, event, revision=1, due=0):
        return await rt.schedule_interest(
            self.ctx, TOPIC, revision=revision, event_id=event, due_at_ms=due
        )

    async def receipt(self, rt, event):
        async with asyncio.timeout(15):
            while True:
                item = await rt.contact_receipt(self.ctx, TOPIC, event)
                if item["decided_at_ms"] is not None:
                    return item
                if item["decision"] == "failed":
                    self.fail(f"check failed: {await rt.task(self.ctx, item['task']).snapshot()}")
                await asyncio.sleep(0.03)

    async def test_concurrent_evidence_restart_quiet_hours_and_withdrawal(self):
        async with self.host() as rt:
            self.assertEqual((await rt.interest(self.ctx, TOPIC))["revision"], 0)
            await rt.set_interest(self.ctx, TOPIC, self.interest, expected_revision=0)
            await asyncio.gather(self.schedule(rt, "first"), self.schedule(rt, "second"))
            receipts = await asyncio.gather(self.receipt(rt, "first"), self.receipt(rt, "second"))
            self.assertEqual(
                sorted(item["decision"] for item in receipts), ["duplicate_evidence", "published"]
            )
            self.assertEqual([item["observation"] for item in receipts], [0, 0])
            self.assertEqual(
                len([e for e in await rt.inbox(self.ctx) if e["kind"] == "finding_published"]), 1
            )
            with self.assertRaises(NotFound):
                await rt.contact_receipt(replace(self.ctx, conversation="other"), TOPIC, "first")
            pending = int(time.time() * 1000) + 180_000
            await self.schedule(rt, "old", due=pending)
        async with self.host() as rt:
            self.evidence = "release 2"
            consent = replace(self.interest, contact=ContactPolicy(minimum_interval_ms=120_000))
            await rt.set_interest(self.ctx, TOPIC, consent, expected_revision=1)
            self.assertEqual((await self.receipt(rt, "old"))["decision"], "policy_changed")
            self.assertEqual((await self.schedule(rt, "old", due=pending))["state"], "cancelled")
            with self.assertRaises(Conflict):
                await self.schedule(rt, "stale")
            await self.schedule(rt, "soon", revision=2)
            self.assertEqual((await self.receipt(rt, "soon"))["decision"], "minimum_interval")
            minute = int(time.time() // 60) % 1440
            quiet = QuietHours((minute - 10) % 1440, (minute + 10) % 1440, 0)
            await rt.set_interest(
                self.ctx,
                TOPIC,
                replace(self.interest, contact=ContactPolicy(quiet_hours=quiet)),
                expected_revision=2,
            )
            await self.schedule(rt, "quiet", revision=3)
            self.assertEqual((await self.receipt(rt, "quiet"))["decision"], "quiet_hours")
            self.evidence = "unchanged"
            await self.schedule(rt, "none", revision=3)
            self.assertEqual((await self.receipt(rt, "none"))["decision"], "no_finding")
            await self.schedule(rt, "withdrawn", revision=3, due=pending)
            await rt.set_interest(self.ctx, TOPIC, None, expected_revision=3)
            self.assertEqual((await self.receipt(rt, "withdrawn"))["decision"], "revoked")
            with self.assertRaises(NotFound):
                await self.schedule(rt, "after_revoke", revision=4)
            self.assertEqual(
                len([e for e in await rt.inbox(self.ctx) if e["kind"] == "finding_published"]), 1
            )

    async def test_inflight_read_cannot_notify_after_withdrawal(self):
        started, finished = asyncio.Event(), asyncio.Event()

        async def lookup(_):
            started.set()
            await finished.wait()
            return "new result"

        async with self.host(lookup) as rt:
            await rt.set_interest(self.ctx, TOPIC, self.interest, expected_revision=0)
            await self.schedule(rt, "inflight")
            try:
                await asyncio.wait_for(started.wait(), 10)
                await rt.set_interest(self.ctx, TOPIC, None, expected_revision=1)
            finally:
                finished.set()
            self.assertEqual((await self.receipt(rt, "inflight"))["decision"], "revoked")
        async with self.host() as rt:
            self.assertEqual((await self.receipt(rt, "inflight"))["decision"], "revoked")
            self.assertFalse(
                any(e["kind"] == "finding_published" for e in await rt.inbox(self.ctx))
            )
