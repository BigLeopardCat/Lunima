# Use external MCP tools

English · [简体中文](mcp.zh-CN.md)

A Python host can act as an MCP client and register tools served by a separate process or HTTP endpoint. The official `mcp` Python SDK negotiates the protocol and transport. `lunima.mcp` binds the selected tools to specific resources and returns receipts. The external service can use its own implementation language. [MCP tools protocol](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) · [Official Python client](https://py.sdk.modelcontextprotocol.io/client/)

## Installation and first call

From the repository root, run `python -m pip install "./sdk/python[mcp]"`. With a platform wheel, give pip the wheel path followed by `[mcp]`. The extra installs the official Python SDK 2.x. Applications that only use the base runtime can install the base package on its own.

Run this example from the repository root. The test service uses the official MCP SDK and the Python standard library. It exposes `lookup(collection, text)`. The host registers it as `catalog.find` and fixes the collection to the resource authorized for the task.

```python
import asyncio
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from mcp import Client, StdioServerParameters

from lunima import Context, Decision, Grant, Runtime, Snapshot, ToolCall
from lunima.mcp import MCPToolBinding, bind_mcp_tools


def arguments(call: ToolCall) -> dict:
    return {"collection": call.resource, "text": json.loads(call.input)["text"]}


def decide(task: Snapshot) -> Decision:
    if task["observations"]:
        return Decision.complete(task["observations"][0]["output"])
    return Decision.act("catalog.find", "public", json.dumps({"text": task["goal"]}))


async def main() -> None:
    with TemporaryDirectory() as temp:
        work = Path(temp)
        server = Path("sdk/python/tests/fixtures/mcp_server.py").resolve()
        transport = StdioServerParameters(
            command=sys.executable, args=["-I", str(server), str(work / "calls.jsonl")]
        )
        async with Client(transport, read_timeout_seconds=15) as client:
            tools = await bind_mcp_tools(
                client.session, {"catalog.find": MCPToolBinding("lookup", "public", arguments)}
            )
            async with Runtime(sqlite=work / "tasks.db", model=decide, tools=tools.registry) as rt:
                ctx = Context("example", "user", "catalog", "assistant")
                task = await rt.submit(ctx, "MCP", grants=[Grant("catalog.find", "public")])
                result = await task.wait(timeout=10)
                print(json.loads(result["artifact"])["structuredContent"])


asyncio.run(main())
```

The example prints `{'collection': 'public', 'length': 3}`. To use Streamable HTTP, pass the MCP endpoint URL to `Client` in place of the stdio transport. The host manages transport credentials and the lifetime of the client. Close the runtime before closing the client. The transport tests exercise both a real stdio subprocess and a loopback Streamable HTTP server with the same grants and tool calls. [Transport tests](../tests/test_mcp.py)

## Tool and resource scope

- `bind_mcp_tools` accepts a connected official `ClientSession` and pages through `tools/list`. Discovery reaches the last page even after finding every requested tool. A missing or repeated requested name, a repeated cursor, or a continuation beyond page 256 fails registration. A missing or whitespace-only description uses the remote tool name in the local catalog. The original entry remains available in `MCPTools.definitions`. If the service changes its tool list, the host can establish a new binding.
- Pass `MCPTools.registry` to `Runtime` or combine it with an existing `ToolRegistry.include`. `definitions[local_name]` contains the remote description and input/output JSON schemas for use when building a model's tool catalog. The remote service supplies the descriptions shown to users or models.
- Each binding registers one remote tool and one exact Lunima resource. Before dispatch, Core checks both the task's `Grant(local_name, resource)` and the tool's registered resource. A task mistakenly granted another resource fails before a `dispatched` event or a remote request.
- The default mapper parses `ToolCall.input` as a JSON object and passes it through unchanged. If a path, tenant, collection, or account argument selects the remote target, implement `arguments(call)` to bind that target to the trusted context or authorized resource. Validate any remaining user-controlled fields. The example reads only `text` from the input. In the test, even a supplied `collection="another"` sends the request to `public`. The Lunima resource name alone does not rewrite remote arguments.
- The remote service supplies `readOnlyHint` and `idempotentHint`. The host must explicitly set `overlap_revisions=True` on an `MCPToolBinding` to allow concurrent goal revisions. If a remote response requests more input, the adapter follows the original call's error path. The host decides how to obtain input or authorization.

## Receipts and recovery

Each dispatch issues one `tools/call`. The adapter sends Core's durable operation ID in `_meta["io.github.bigleopardcat.lunima/operation-id"]`. A service supporting reconciliation can store that ID with the actual result when it applies an external effect and look up the same ID after reconnecting. The ID provides correlation.

A successful receipt is a UTF-8 JSON string containing `content` in protocol order and `structuredContent` when the remote service supplies it. Inspect each block's `type` for text, resource references, or other data. Receipts written to Lunima are limited to 256 KiB by default. `max_result_bytes` accepts values from 1 byte through 1 MiB. Discovery and each remote request have a 30-second default timeout, configurable with `timeout`.

If the tool reports `isError`, raises a JSON-RPC error, times out, or returns an oversized result, Core reconciles the original operation. Without an independent receipt source, the task waits with its original ID and reason. Supply `reconcile(call)` on the binding to query the provider by original ID and resource and return `Reconciliation.applied(output)` when verified. Return `safe_to_retry()` only when a retry is known to be safe. Use `await task.recheck(operation)` to recheck a pending receipt. [Tool receipts and retries](extensions.md#tools-with-external-effects)

If an upgrade binds the tool to a new resource, `reconcile` still receives the original `ToolCall`. Locate the ledger for the original context and resource. Return `Reconciliation.unknown(...)` when the old account or service cannot be queried. Reconciliation and execution are separate callbacks. Writes to resources removed from the binding cannot be dispatched again.
