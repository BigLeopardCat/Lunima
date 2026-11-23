"""Black-box tests of the exported gateway with an independent official MCP client."""

import asyncio
import json
import os
import sys
import tempfile
import unittest
from importlib.util import find_spec
from pathlib import Path
from uuid import uuid4

HAS_MCP = find_spec("mcp") is not None
if HAS_MCP:
    from mcp import Client, StdioServerParameters

HOST = Path(__file__).parent / "fixtures" / "lunima_mcp_server.py"


@unittest.skipUnless(HAS_MCP, "install the lunima[mcp] extra for MCP transport tests")
class MCPServerTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        self.tenant = str(uuid4())

    def client(self, subject="owner", preset="default"):
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        return Client(
            StdioServerParameters(
                command=sys.executable,
                args=["-I", str(HOST), str(self.directory), self.tenant, subject, preset],
                env={"LUNIMA_TEST_DATABASE_URL": url} if url else {},
            )
        )

    async def invoke(self, client, name, error=None, **arguments):
        result = await client.call_tool("lunima_" + name, arguments)
        self.assertEqual(result.is_error, error is not None, result.content)
        data = result.structured_content
        self.assertEqual(json.loads(result.content[0].text), data)
        if error:
            self.assertEqual(data["code"], error)
        return data

    async def wait(self, client, handle, state):
        async with asyncio.timeout(15):
            while True:
                current = await self.invoke(client, "status", handle=handle)
                if current["state"] == state:
                    return current
                self.assertNotIn(current["state"], ("completed", "failed", "cancelled"))
                await asyncio.sleep(0.03)

    async def test_discover_submit_trace_and_read_only_the_delivered_result(self):
        async with self.client() as client:
            tools = {tool.name: tool for tool in (await client.list_tools()).tools}
            self.assertEqual(
                set(tools),
                {
                    f"lunima_{name}"
                    for name in ("submit", "status", "trace", "steer", "cancel", "result")
                },
            )
            schema = tools["lunima_submit"].input_schema
            self.assertFalse(schema["additionalProperties"])
            self.assertEqual(set(schema["properties"]), {"goal", "command_id"})
            for extra in (
                {"tenant": "other"},
                {"grants": [{"tool": "fixture.echo", "resource": "private"}]},
            ):
                await self.invoke(
                    client,
                    "submit",
                    error="invalid_arguments",
                    goal="sensitive goal",
                    command_id="start",
                    **extra,
                )
            submission = dict(goal="sensitive goal", command_id="start")
            first, duplicate = await asyncio.gather(
                *(self.invoke(client, "submit", **submission) for _ in range(2))
            )
            self.assertEqual(first, duplicate)
            await self.invoke(
                client, "submit", goal="different", command_id="start", error="conflict"
            )
            handle = first["handle"]
            status = await self.wait(client, handle, "completed")
            self.assertEqual(set(status), {"task", "state", "version", "cursor", "waiting_on"})
            self.assertEqual(status["task"], first["task"])
            page = await self.invoke(client, "trace", handle=handle, limit=1)
            rest = await self.invoke(client, "trace", handle=handle, after=page["next_after"])
            events = page["events"] + rest["events"]
            self.assertEqual(len(page["events"]), 1)
            for event in events:
                self.assertEqual(
                    set(event),
                    {"task", "sequence", "kind", "occurred_at_ms", "version", "operation"},
                )
            self.assertEqual(rest["next_after"], status["cursor"])
            for private in ("sensitive goal", "host-secret", "fixture.echo", "owner"):
                self.assertNotIn(private, json.dumps([events, status]))
            delivered = await self.invoke(client, "result", handle=handle)
            self.assertEqual(delivered, {"task": first["task"], "artifact": "sensitive goal"})
        self.assertEqual(len((self.directory / "calls.txt").read_text().splitlines()), 1)

    async def test_human_gate_control_versions_replay_and_raw_ids(self):
        async with self.client() as client:
            handle = (await self.invoke(client, "submit", goal="review sensitive", command_id="a"))[
                "handle"
            ]
            host_task_id = (self.directory / "host-task.txt").read_text()
            signature = handle.rsplit(".", 1)[1]
            for impostor in (host_task_id, host_task_id + "." + signature, handle + "非"):
                await self.invoke(
                    client,
                    "cancel",
                    handle=impostor,
                    version=1,
                    command_id="attack",
                    error="task_unavailable",
                )
            status = await self.wait(client, handle, "waiting")
            self.assertEqual(status["waiting_on"], ["action_approval"])
            await self.invoke(client, "result", handle=handle, error="result_unavailable")
            await self.invoke(
                client,
                "steer",
                handle=handle,
                version=1,
                command_id="a2",
                text="approve",
                allow=True,
                error="invalid_arguments",
            )
            steering = dict(
                handle=handle,
                version=1,
                command_id="a2",
                text="review the revision",
                mode="replace",
            )
            changed = await self.invoke(client, "steer", **steering)
            self.assertEqual(changed["version"], 2)
            self.assertNotIn("review the revision", json.dumps(changed))
            self.assertEqual(changed, await self.invoke(client, "steer", **steering))
            status = await self.wait(client, handle, "waiting")
            self.assertEqual(status["waiting_on"], ["action_approval"])
            await self.invoke(
                client, "cancel", handle=handle, version=1, command_id="stale", error="conflict"
            )
            cancel = dict(handle=handle, version=2, command_id="cancel")
            receipt = await self.invoke(client, "cancel", **cancel)
            self.assertEqual(receipt["state"], "cancelled")
            self.assertEqual(receipt, await self.invoke(client, "cancel", **cancel))
        self.assertFalse((self.directory / "calls.txt").exists())

    async def test_restart_scope_and_empty_grants(self):
        submission = dict(goal="public task", command_id="stable-id")
        async with self.client() as client:
            original = await self.invoke(client, "submit", **submission)
            await self.wait(client, original["handle"], "completed")
        async with self.client() as restarted:
            self.assertEqual(original, await self.invoke(restarted, "submit", **submission))
            self.assertEqual(
                (await self.invoke(restarted, "status", handle=original["handle"]))["state"],
                "completed",
            )
        async with self.client(subject="someone-else") as other:
            await self.invoke(other, "status", handle=original["handle"], error="task_unavailable")
        async with self.client(preset="empty") as restricted:
            self.assertNotIn(
                "lunima_result", {tool.name for tool in (await restricted.list_tools()).tools}
            )
            await self.invoke(
                restricted, "status", handle=original["handle"], error="task_unavailable"
            )
            failed = await self.invoke(restricted, "submit", **submission)
            self.assertNotEqual(original["task"], failed["task"])
            await self.wait(restricted, failed["handle"], "failed")
        async with self.client(preset="ephemeral") as rotated:
            await self.invoke(
                rotated, "status", handle=original["handle"], error="task_unavailable"
            )
            recovered = await self.invoke(rotated, "submit", **submission)
            self.assertEqual(original["task"], recovered["task"])
            self.assertNotEqual(original["handle"], recovered["handle"])
            await self.wait(rotated, recovered["handle"], "completed")
        self.assertEqual(len((self.directory / "calls.txt").read_text().splitlines()), 1)
