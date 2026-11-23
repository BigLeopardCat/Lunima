"""Exercise host instructions and persistent human review through the installed SDK."""

import asyncio
import json
import os
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path
from uuid import uuid4

from lunima import (
    ApprovalPolicy,
    ApprovalRule,
    Conflict,
    Context,
    Decision,
    Grant,
    ModelInput,
    NotFound,
    Peer,
    Runtime,
    Tool,
)

WRITE = Grant("record.write", "shared")
RULE = ApprovalRule(WRITE.tool, WRITE.resource)


def echo(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act(WRITE.tool, WRITE.resource, task["goal"])


async def pending(task):
    snap = await task.wait(states=["waiting"], timeout=10)
    assert snap["state"] == "waiting", snap
    return next(reason for reason in snap["waiting_on"] if reason["kind"] == "action_approval")


class PolicyContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        self.store = {"postgres": url} if url else {"sqlite": Path(temp.name) / "tasks.sqlite"}
        self.ctx = Context(str(uuid4()), "principal", "chat", "assistant")
        self.calls = []

    def host(self, model=echo, **options):
        def execute(call):
            self.calls.append(call)
            return call.input

        return Runtime(
            **self.store, model=model, tools={WRITE.tool: Tool(execute)}, workers=2, **options
        )

    async def test_host_instructions_only_reach_the_model_for_the_resolved_context(self):
        seen = []
        instruction = "Use the host's editorial voice."

        async def resolve(ctx):
            return instruction if ctx.agent == "assistant" else None

        def model(request: ModelInput):
            seen.append((request["context"]["agent"], request.get("system_instructions")))
            return echo(request)

        visitor = replace(self.ctx, agent="visitor")
        async with self.host(model, system_instructions=resolve) as runtime:
            for context in (self.ctx, visitor):
                task = await runtime.submit(context, "Summarize this.", grants=[WRITE])
                result = await task.wait(timeout=10)
                self.assertEqual(result["artifact"], "Summarize this.")
                public = [result, await task.events(), await runtime.history(context)]
                self.assertNotIn(instruction, json.dumps(public))
                self.assertNotIn("system_instructions", json.dumps(public))
            self.assertEqual(seen, [("assistant", instruction)] * 2 + [("visitor", None)] * 2)
            self.assertEqual([c.input for c in self.calls], ["Summarize this."] * 2)
        async with self.host(model, system_instructions="Updated directions.") as runtime:
            task = await runtime.submit(self.ctx, "Again", grants=[WRITE])
            self.assertEqual((await task.wait(timeout=10))["artifact"], "Again")
        self.assertEqual(seen[-1], ("assistant", "Updated directions."))

    async def test_rules_follow_the_authenticated_principal_and_compare_revisions(self):
        async with self.host() as runtime:
            self.assertEqual(await runtime.approval_policy(self.ctx), ApprovalPolicy(0, ()))
            results = await asyncio.gather(
                runtime.set_approval_policy(self.ctx, [RULE, RULE], expected_revision=0),
                runtime.set_approval_policy(
                    self.ctx, [ApprovalRule("other.read")], expected_revision=0
                ),
                return_exceptions=True,
            )
            self.assertEqual(sum(isinstance(item, Conflict) for item in results), 1)
            actual = await runtime.approval_policy(
                replace(self.ctx, conversation="other", agent="peer")
            )
            self.assertIn(actual, results)
            self.assertEqual(actual.revision, 1)
            self.assertEqual(len(actual.rules), 1)
            duplicate = await runtime.set_approval_policy(
                self.ctx, actual.rules, expected_revision=1
            )
            self.assertEqual(duplicate, actual)
            for other in (replace(self.ctx, tenant="other"), replace(self.ctx, subject="other")):
                self.assertEqual((await runtime.approval_policy(other)).rules, ())

    async def test_each_matching_proposal_needs_its_own_scoped_decision(self):
        def model(task):
            if len(task["observations"]) < 2:
                return Decision.act(WRITE.tool, task["goal"], "the same input")
            return Decision.complete(task["observations"][-1]["output"])

        async with self.host(model) as runtime:
            await runtime.set_approval_policy(self.ctx, [RULE], expected_revision=0)
            denied = await runtime.submit(self.ctx, WRITE.resource)
            self.assertIn("outside host grant", (await denied.wait(timeout=10))["problem"])
            self.assertNotIn(
                "action_approval_requested", [e["kind"] for e in await denied.events()]
            )
            other = await runtime.submit(self.ctx, "private", grants=[Grant(WRITE.tool, "private")])
            self.assertEqual((await other.wait(timeout=10))["artifact"], "the same input")
            self.calls.clear()
            task = await runtime.submit(
                self.ctx, WRITE.resource, grants=[WRITE], pause_before=WRITE.tool
            )
            checkpoint = await task.wait(states=["waiting"], timeout=10)
            self.assertEqual(checkpoint["waiting_on"][0]["kind"], "before_dispatch")
            await task.release(version=1)
            first = await pending(task)
            self.assertEqual(
                first["action"],
                {"tool": WRITE.tool, "resource": WRITE.resource, "input": "the same input"},
            )
            self.assertEqual(first["policy_revision"], 1)
            self.assertEqual(self.calls, [])
            other_chat = runtime.task(replace(self.ctx, conversation="other"), task.id)
            with self.assertRaises(NotFound):
                await other_chat.review_action(first["request"], allow=True, version=1)
            receipt = await task.review_action(
                first["request"], allow=True, version=1, command_id="approve-once"
            )
            second = await pending(task)
            self.assertNotEqual(first["request"], second["request"])
            self.assertEqual([call.operation for call in self.calls], [first["request"]])
            replay = await task.review_action(
                first["request"], allow=True, version=1, command_id="approve-once"
            )
            self.assertEqual(replay, receipt)
            decision = next(e for e in await task.events() if e["kind"] == "action_approved")
            self.assertEqual(json.loads(decision["detail"])["reviewed_by"], self.ctx.subject)
            with self.assertRaises(Conflict):
                await task.review_action(first["request"], allow=True, version=1)
            await task.review_action(second["request"], allow=False, version=1)
            self.assertEqual((await task.snapshot())["waiting_on"][0]["kind"], "action_declined")
            self.assertEqual(len(self.calls), 1)
            await task.cancel(version=1)
            with self.assertRaises(Conflict):
                await task.review_action(second["request"], allow=True, version=1)

    async def test_saved_action_survives_restart_and_rule_removal(self):
        async with self.host() as runtime:
            await runtime.set_approval_policy(
                self.ctx, [ApprovalRule(WRITE.tool)], expected_revision=0
            )
            task = await runtime.submit(self.ctx, "original", grants=[WRITE])
            first = await pending(task)
            await task.steer("revised", replace=True, version=1)
            second = await pending(task)
            self.assertNotEqual(first["request"], second["request"])
            self.assertEqual(second["action"]["input"], "revised")

        def after_restart(task):
            if not task["observations"]:
                raise AssertionError("asking the model to recreate an approved action")
            return Decision.complete(task["observations"][-1]["output"])

        async with self.host(after_restart) as runtime:
            self.assertEqual(
                (await runtime.approval_policy(self.ctx)).rules, (ApprovalRule(WRITE.tool),)
            )
            task = runtime.task(self.ctx, task.id)
            self.assertEqual(await pending(task), second)
            await runtime.set_approval_policy(self.ctx, [], expected_revision=1)
            with self.assertRaises(Conflict):
                await task.review_action(first["request"], allow=True, version=2)
            self.assertEqual(self.calls, [])
            await task.review_action(second["request"], allow=True, version=2)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "revised")
            self.assertEqual(
                [(call.operation, call.input) for call in self.calls],
                [(second["request"], "revised")],
            )

    async def test_delegation_and_timer_share_policy_and_private_checks_stay_private(self):
        peer = Peer("peer-chat", "peer", [WRITE])

        def model(task):
            if task["goal"] == "delegate":
                if task.get("delegates"):
                    return Decision.complete(task["delegates"][0]["reply"])
                return Decision.delegate(
                    [
                        {
                            "conversation": peer.conversation,
                            "agent": peer.agent,
                            "question": "peer action",
                        }
                    ]
                )
            return echo(task)

        async with self.host(model, completion=lambda task, candidate: None) as runtime:
            await runtime.set_approval_policy(self.ctx, [RULE], expected_revision=0)
            parent = await runtime.submit(self.ctx, "delegate", peers=[peer])
            root = await parent.wait(states=["waiting"], timeout=10)
            child_ctx = replace(self.ctx, conversation=peer.conversation, agent=peer.agent)
            child = runtime.task(child_ctx, root["delegates"][0]["task"])
            request = await pending(child)
            self.assertEqual(self.calls, [])
            await child.review_action(request["request"], allow=True, version=1)
            self.assertEqual((await parent.wait(timeout=10))["artifact"], "peer action")
            for event_id in ("scheduled", "private"):
                await runtime.schedule(
                    self.ctx,
                    source="clock",
                    event_id=event_id,
                    due_at_ms=1,
                    goal="timer action",
                    grants=[WRITE],
                    background=event_id == "private",
                )
                async with asyncio.timeout(10):
                    while (occurrence := await runtime.occurrence(self.ctx, "clock", event_id))[
                        "state"
                    ] != "fired":
                        await asyncio.sleep(0.01)
                scheduled = runtime.task(self.ctx, occurrence["task"])
                if event_id == "scheduled":
                    request = await pending(scheduled)
                    await scheduled.cancel(version=1)
                    self.assertIn(
                        "action_approval_requested", [e["kind"] for e in await scheduled.events()]
                    )
                else:
                    result = await scheduled.wait(timeout=10)
                    self.assertEqual(result["state"], "failed")
                    self.assertIn("background check", result["problem"])
                    self.assertNotIn(
                        scheduled.id, [event["task"] for event in await runtime.inbox(self.ctx)]
                    )
            self.assertEqual(len(self.calls), 1)

    async def test_approved_delivery_satisfies_the_same_action_review(self):
        def propose(task):
            return Decision.request_delivery(
                "text", WRITE.tool, WRITE.resource, "text", "deliver text"
            )

        async with self.host(propose, completion=lambda task, candidate: None) as runtime:
            await runtime.set_approval_policy(self.ctx, [RULE], expected_revision=0)
            task = await runtime.submit(self.ctx, "deliver", required_delivery=WRITE)
            snapshot = await task.wait(states=["waiting"], timeout=10)
            request = snapshot["delivery"]["id"]
            self.assertEqual(self.calls, [])
            await task.decide(request, allow=True, version=1)
            self.assertEqual((await task.wait(timeout=10))["artifact"], "text")
            self.assertEqual([call.operation for call in self.calls], [request])
            self.assertNotIn("action_approval_requested", [e["kind"] for e in await task.events()])
