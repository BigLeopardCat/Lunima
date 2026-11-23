# Lunima

English · [简体中文](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/README.zh-CN.md)

Lunima is an embeddable runtime for asynchronous agents. Your application supplies the model and tools. The Rust core schedules work, enforces permissions, handles changes to a running task, and records the events it needs to recover. Python applications use `asyncio` and can store tasks in SQLite or PostgreSQL.

## Installation

Use Python 3.11 or later. Install a wheel for your platform in your project's virtual environment with `python -m pip install <path-to-wheel>`. Each platform wheel includes the native runtime. You can also install `lunima-0.2.0.tar.gz`. The source distribution includes the matching Core source, and pip uses Maturin to compile it locally.

To build from a checkout, run the following commands at the repository root. Source builds require Rust 1.92 or later and a C toolchain. Linux builds also require the OpenSSL development files and `pkg-config`. The distributions are written to `target/python-dist`.

```console
python -m pip install build
python -m build --outdir target/python-dist sdk/python
python -m pip install --no-index --find-links target/python-dist lunima==0.2.0
```

## Your first task

This example registers a text-normalization tool, grants one task access to its input resource, and returns the observed tool output. It uses a temporary SQLite database.

```python
import asyncio
from pathlib import Path
from tempfile import TemporaryDirectory

from lunima import Context, Decision, Grant, Runtime, Snapshot, Tool, ToolCall


def decide(task: Snapshot) -> Decision:
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act("text.normalize", "input", task["goal"])


async def normalize(call: ToolCall) -> str:
    return " ".join(call.input.split())


async def main() -> None:
    with TemporaryDirectory() as directory:
        async with Runtime(
            sqlite=Path(directory) / "state.db",
            model=decide,
            tools={"text.normalize": Tool(normalize, overlap_revisions=True)},
        ) as runtime:
            ctx = Context("example", "user-1", "chat-1", "assistant")
            task = await runtime.submit(ctx, "a   b", grants=[Grant("text.normalize", "input")])
            print((await task.wait(timeout=10))["artifact"])


asyncio.run(main())
```

The program prints `a b`. Both the model and the tool can be ordinary or async Python functions. The SDK runs synchronous callbacks in a thread and async callbacks on the host event loop. Each tool call carries a stable `operation` ID that the host can use to record and look up an external effect.

## Integrating with an application

| What the host needs to do | Public API |
| --- | --- |
| Combine local providers or load a separately packaged tool | `ToolRegistry.include`, `ToolRegistry.load`, `Tool`, `Reconciliation` |
| Validate a proposed answer or an artifact awaiting delivery | `Runtime(completion=...)`, `CompletionPolicy` |
| Supply system instructions or require human approval for a tool or resource | `Runtime(system_instructions=...)`, `Runtime.set_approval_policy`, `Task.review_action` |
| Use external MCP tools or expose tasks to an MCP client | `lunima.mcp` and `lunima.mcp_server` in the optional `mcp` extra |
| Export task diagnostics without application content | `Task.trace(after=..., limit=...)` |
| Submit a task, revise its goal, cancel it, or wait for a state | `Runtime.submit`, `Task.steer`, `Task.cancel`, `Task.wait` |
| Answer a question, approve a delivery, or release a checkpoint | `Task.reply`, `Task.decide`, `Task.release` |
| Reopen a conversation or subscribe to task events | `Runtime.history`, `Runtime.task`, `Task.snapshot`, `Task.events`, `Task.stream` |
| Revise a plan, delegate work, record memory by topic, or schedule a follow-up | `Decision.plan`, `Decision.delegate`, `Runtime.change_memory`, `Runtime.schedule` |

Keep one runtime owner per database open for the lifetime of your application and share it across requests. Use `postgres=dsn` for PostgreSQL or `sqlite=path` for a local file. Your host handles authentication, channels, tool credentials, and business policy. [Public API and lifecycle](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/api.md) · [Writing and distributing extensions](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/extensions.md)

The guides include working examples for configuring approvals, integrating MCP in either direction, inspecting runtime behavior, and evaluating a model adapter. [System instructions and approvals](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/policies.md) · [Using external MCP tools](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/mcp.md) · [Serving tasks over MCP](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/mcp-server.md) · [Task traces](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/observability.md) · [Behavior evaluations](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/evaluation.md)
