"""Exercise official MCP clients and a separate MCP service with no Lunima imports."""

import asyncio
import json
import os
import sys
import tempfile
import unittest
from dataclasses import replace
from importlib.util import find_spec
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, Reconciliation, Runtime

HAS_MCP = find_spec("mcp") is not None
if HAS_MCP:
    from mcp import Client, StdioServerParameters

    from lunima.mcp import MCPToolBinding, bind_mcp_tools

SERVER = Path(__file__).parent / "fixtures" / "mcp_server.py"


def model(task):
    if task["observations"]:
        return Decision.complete(task["observations"][0]["output"])
    action = json.loads(task["goal"])
    return Decision.act(action["tool"], action["resource"], json.dumps(action["arguments"]))


def goal(tool, resource, arguments):
    return json.dumps({"tool": tool, "resource": resource, "arguments": arguments})


@unittest.skipUnless(HAS_MCP, "install the lunima[mcp] extra for MCP transport tests")
class MCPTransportTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)
        self.ledger = self.directory / "calls.jsonl"
        self.ctx = Context("test", str(uuid4()), "transport", "agent")
        url = os.getenv("LUNIMA_TEST_DATABASE_URL")
        self.database = {"postgres": url} if url else {"sqlite": self.directory / "state.db"}

    def stdio(self):
        return Client(
            StdioServerParameters(
                command=sys.executable, args=["-I", str(SERVER), str(self.ledger)]
            )
        )

    def calls(self):
        if self.ledger.exists():
            return [
                json.loads(line) for line in self.ledger.read_text(encoding="utf-8").splitlines()
            ]
        return []

    async def check_lookup(self, client):
        def arguments(call):
            return {"collection": call.resource, "text": json.loads(call.input)["text"]}

        binding = MCPToolBinding("lookup", "public", arguments=arguments)
        tools = await bind_mcp_tools(client.session, {"catalog.find": binding})
        self.assertEqual(set(tools.registry), {"catalog.find"})
        self.assertEqual(tools.registry["catalog.find"].resources, {"public"})
        self.assertEqual(
            set(tools.definitions["catalog.find"].input_schema["properties"]),
            {"collection", "text"},
        )
        with self.assertRaisesRegex(ValueError, "not advertised"):
            await bind_mcp_tools(client.session, {"missing": replace(binding, name="missing")})
        async with Runtime(model=model, tools=tools.registry, **self.database) as runtime:
            request = goal("catalog.find", "public", {"collection": "another", "text": "青"})
            denied = await runtime.submit(self.ctx, request)
            blocked = await runtime.submit(
                self.ctx,
                goal("catalog.find", "elsewhere", {"text": "no"}),
                grants=[Grant("catalog.find", "elsewhere")],
            )
            for task, reason in ((denied, "outside host grant"), (blocked, "unavailable")):
                snapshot = await task.wait(timeout=10)
                self.assertEqual(snapshot["state"], "failed")
                self.assertIn(reason, snapshot["problem"])
                self.assertFalse(snapshot.get("pending_receipts"))
                self.assertNotIn("dispatched", [event["kind"] for event in await task.trace()])
            self.assertEqual(self.calls(), [])
            allowed = await runtime.submit(
                self.ctx, request, grants=[Grant("catalog.find", "public")]
            )
            final = await allowed.wait(timeout=10)
            self.assertEqual(
                json.loads(final["artifact"]),
                {
                    "structuredContent": {"collection": "public", "length": 1},
                    "content": [{"type": "text", "text": "青"}],
                },
            )
            operation = self.calls()[0]["operation"]
            self.assertEqual(
                self.calls(), [{"operation": operation, "tool": "lookup", "value": "public"}]
            )
            dispatched = [
                json.loads(e["detail"])[0]
                for e in await allowed.events()
                if e["kind"] == "dispatched"
            ]
            self.assertEqual(dispatched, [operation])

    async def test_stdio_discovery_resource_grants_and_structured_result(self):
        async with self.stdio() as client:
            await self.check_lookup(client)

    async def test_mcp_schema_repairs_both_read_and_write_before_contact(self):
        async with self.stdio() as client:
            imported = await bind_mcp_tools(
                client.session,
                {
                    "catalog.find": MCPToolBinding("lookup", "public"),
                    "document.change": MCPToolBinding("change", "sandbox"),
                },
            )
            cases = {
                "catalog.find": ("public", {"collection": "public", "text": "seed"}, "/text"),
                "document.change": ("sandbox", {"value": "confirmed"}, "/value"),
            }

            def decide(task):
                name = task["goal"]
                resource, valid, path = cases[name]
                self.assertEqual([item["tool"] for item in task["tools"]], [name])
                self.assertEqual(
                    task["tools"][0]["input_schema"], imported.definitions[name].input_schema
                )
                if task["observations"]:
                    return Decision.complete(task["observations"][0]["output"])
                if issue := task.get("tool_feedback"):
                    self.assertIn(path, [i["path"] for i in issue["issues"]])
                    return Decision.act(name, resource, json.dumps(valid))
                return Decision.act(name, resource, "{}")

            async with Runtime(**self.database, model=decide, tools=imported.registry) as runtime:
                for name, (resource, _, _) in cases.items():
                    task = await runtime.submit(self.ctx, name, grants=[Grant(name, resource)])
                    self.assertEqual((await task.wait(timeout=10))["state"], "completed")
                    kinds = [e["kind"] for e in await task.trace()]
                    self.assertEqual(
                        (kinds.count("tool_input_rejected"), kinds.count("dispatched")), (1, 1)
                    )
            self.assertEqual([entry["tool"] for entry in self.calls()], ["lookup", "change"])

    async def test_streamable_http_loopback(self):
        endpoint = self.directory / "port"
        process = await asyncio.create_subprocess_exec(
            sys.executable,
            "-I",
            SERVER,
            self.ledger,
            endpoint,
            stdout=asyncio.subprocess.DEVNULL,
            stderr=asyncio.subprocess.PIPE,
        )
        try:
            async with asyncio.timeout(15):
                while not endpoint.exists() or not endpoint.stat().st_size:
                    if process.returncode is not None:
                        self.fail((await process.stderr.read()).decode(errors="replace"))
                    await asyncio.sleep(0.05)
                port = int(endpoint.read_text(encoding="ascii"))
                async with Client(f"http://127.0.0.1:{port}/mcp") as client:
                    await self.check_lookup(client)
        finally:
            if process.returncode is None:
                process.terminate()
            await process.communicate()

    async def test_uncertain_write_recovers_using_provider_receipt_without_replay(self):
        binding = MCPToolBinding("change", "document")
        async with self.stdio() as client:
            tools = await bind_mcp_tools(client.session, {"edit": binding}, timeout=1)
            self.assertFalse(tools.registry["edit"].overlap_revisions)
            async with Runtime(model=model, tools=tools.registry, **self.database) as runtime:
                wrong = await runtime.submit(
                    self.ctx,
                    goal("edit", "elsewhere", {"value": "do not write"}),
                    grants=[Grant("edit", "elsewhere")],
                )
                self.assertEqual((await wrong.wait(timeout=10))["state"], "failed")
                self.assertNotIn("dispatched", [e["kind"] for e in await wrong.trace()])
                self.assertEqual(self.calls(), [])
                task = await runtime.submit(
                    self.ctx,
                    goal("edit", "document", {"value": "timeout"}),
                    grants=[Grant("edit", "document")],
                )
                pending = await task.wait(states=["waiting"], timeout=10)
                operation = pending["pending_receipts"][0]["operation"]
                self.assertEqual(
                    self.calls(), [{"operation": operation, "tool": "change", "value": "timeout"}]
                )
                checked = await task.recheck(operation)
                self.assertEqual(checked["state"], "waiting")

        def reconcile(call):
            if call.resource == "document" and any(
                item["operation"] == call.operation for item in self.calls()
            ):
                return Reconciliation.applied("recorded by the provider")
            return Reconciliation.unknown("no matching record")

        async with self.stdio() as client:
            tools = await bind_mcp_tools(
                client.session,
                {"edit": replace(binding, resource="new-document", reconcile=reconcile)},
            )
            async with Runtime(model=model, tools=tools.registry, **self.database) as runtime:
                recovered = runtime.task(self.ctx, task.id)
                await recovered.recheck(operation)
                self.assertEqual(
                    (await recovered.wait(timeout=10))["artifact"], "recorded by the provider"
                )
                self.assertEqual(len(self.calls()), 1)

    async def test_tool_error_protocol_error_and_oversized_results_remain_unverified(self):
        async with self.stdio() as client:
            tools = await bind_mcp_tools(
                client.session, {"edit": MCPToolBinding("change", "document")}, max_result_bytes=80
            )
            async with Runtime(model=model, tools=tools.registry, **self.database) as runtime:
                for value, reason in [
                    ("error", "partially applied"),
                    ("rpc", "fixture protocol error"),
                    ("文" * 40, "80-byte"),
                ]:
                    task = await runtime.submit(
                        self.ctx,
                        goal("edit", "document", {"value": value}),
                        grants=[Grant("edit", "document")],
                    )
                    pending = await task.wait(states=["waiting"], timeout=10)
                    self.assertFalse(pending["observations"])
                    self.assertIn(reason, pending["pending_receipts"][0]["evidence"])
                    await task.recheck(pending["pending_receipts"][0]["operation"])
                self.assertEqual(len(self.calls()), 3)
