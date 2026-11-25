"""Stdio MCP service with controlled pagination and a log of actual requests."""

import asyncio
import json
import sys
from pathlib import Path

from mcp import types
from mcp.server import Server
from mcp.server.stdio import stdio_server

ledger = Path(sys.argv[1])
mode = sys.argv[2]
cursor_token = "page/2?opaque=+"
lookup = types.Tool(
    name="lookup",
    description=" \t ",
    input_schema={"type": "object"},
    output_schema={
        "type": "object",
        "properties": {"found": {"type": "boolean"}},
        "required": ["found"],
    },
)
other = types.Tool(name="other", input_schema={"type": "object"})


def record(**entry):
    with ledger.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps(entry) + "\n")


async def list_tools(ctx, params):
    cursor = params.cursor if params else None
    record(cursor=cursor)
    if mode == "endless":
        return types.ListToolsResult(tools=[], next_cursor=str(int(cursor or "0") + 1))
    if cursor is None:
        first = lookup if mode == "duplicate" else other
        return types.ListToolsResult(tools=[first], next_cursor=cursor_token)
    if cursor != cursor_token:
        raise ValueError("unexpected cursor")
    if mode == "cycle":
        return types.ListToolsResult(tools=[], next_cursor=cursor_token)
    return types.ListToolsResult(tools=[lookup])


async def call_tool(ctx, params):
    operation = ctx.meta["io.github.bigleopardcat.lunima/operation-id"]
    record(tool=params.name, operation=operation)
    return types.CallToolResult(
        content=[], structured_content={"found": (params.arguments or {}).get("found", True)}
    )


async def main():
    server = Server("paged-fixture", on_list_tools=list_tools, on_call_tool=call_tool)
    async with stdio_server() as (reader, writer):
        await server.run(reader, writer, server.create_initialization_options())


asyncio.run(main())
