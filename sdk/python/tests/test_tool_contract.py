"""Public tool contracts, exercised through the installed wheel's native scheduler."""

import json
import os
import tempfile
import unittest
from pathlib import Path
from uuid import uuid4

from lunima import ApprovalRule, Context, Decision, Grant, Runtime, Tool, ToolDefinition


class StructuredTools(unittest.IsolatedAsyncioTestCase):
    async def test_read_coverage_and_repair_before_write_approval(self):
        ctx = Context("fixture", str(uuid4()), "main", "agent")
        read, write = Grant("ledger.read", "desk"), Grant("device.label", "unit")
        obj = {"type": "object", "additionalProperties": False}
        fields = {**obj, "properties": {"content": {"type": "string"}}, "required": ["content"]}
        read_def = ToolDefinition(
            "Read a ledger",
            {**obj, "properties": {}},
            "read",
            "The coverage field identifies the directions queried.",
        )
        write_def = ToolDefinition(
            "Label a device",
            {
                **obj,
                "properties": {"body": fields},
                "required": ["body"],
            },
            "write",
            "The provider confirms the stored label.",
        )
        calls = []

        def execute(call):
            calls.append(call.tool)
            if call.tool == read.tool:
                return json.dumps({"coverage": ["incoming"], "records": []})
            return json.loads(call.input)["body"]["content"]

        def model(task):
            definitions = {item["tool"]: item for item in task["tools"]}
            self.assertEqual(set(definitions), {read.tool, write.tool})
            self.assertEqual(definitions[read.tool]["receipt"], read_def.receipt)
            if not task["observations"]:
                return Decision.act(read.tool, read.resource, "{}")
            if len(task["observations"]) == 2:
                return Decision.complete("approved label")
            if feedback := task.get("tool_feedback"):
                self.assertIn("/body", [issue["path"] for issue in feedback["issues"]])
                args = {"body": {"content": "approved label"}}
            else:
                args = {"content": "misplaced"}
            return Decision.act(write.tool, write.resource, json.dumps(args))

        with tempfile.TemporaryDirectory() as directory:
            url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
            store = {"postgres": url} if url else {"sqlite": Path(directory) / "test.db"}
            tools = {
                read.tool: Tool(execute, definition=read_def),
                write.tool: Tool(execute, resources=[write.resource], definition=write_def),
                "hidden": Tool(execute, definition=read_def),
            }
            async with Runtime(**store, model=model, tools=tools) as runtime:
                await runtime.set_approval_policy(
                    ctx, [ApprovalRule(write.tool)], expected_revision=0
                )
                task = await runtime.submit(ctx, "label", grants=[read, write])
                held = await task.wait(states=["waiting"], timeout=10)
                self.assertEqual(calls, [read.tool])
                await task.review_action(held["waiting_on"][0]["request"], allow=True, version=1)
                self.assertEqual((await task.wait(timeout=10))["artifact"], "approved label")
                self.assertEqual(calls, [read.tool, write.tool])
                self.assertEqual(
                    sum(e["kind"] == "tool_input_rejected" for e in await task.trace()), 1
                )
