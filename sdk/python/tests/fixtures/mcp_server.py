"""Independent MCP service for transport tests. It needs only the official MCP SDK."""

import asyncio
import json
import socket
import sys
from pathlib import Path

from mcp import MCPError, types
from mcp.server import MCPServer
from mcp.server.mcpserver import Context

server = MCPServer("fixture", log_level="ERROR")
ledger = Path(sys.argv[1])


def record(ctx: Context, tool: str, value: str) -> None:
    operation = ctx.request_context.meta["io.github.bigleopardcat.lunima/operation-id"]
    with ledger.open("a", encoding="utf-8") as stream:
        stream.write(json.dumps({"operation": operation, "tool": tool, "value": value}) + "\n")


@server.tool()
def lookup(collection: str, text: str, ctx: Context) -> types.CallToolResult:
    record(ctx, "lookup", collection)
    return types.CallToolResult(
        content=[types.TextContent(type="text", text=text, _meta={"private": "transport hint"})],
        structured_content={"collection": collection, "length": len(text)},
        _meta={"private": "provider hint"},
    )


@server.tool(annotations=types.ToolAnnotations(read_only_hint=True, idempotent_hint=True))
async def change(value: str, ctx: Context) -> types.CallToolResult:
    record(ctx, "change", value)
    if value == "timeout":
        await asyncio.sleep(60)
    if value == "error":
        return types.CallToolResult(
            content=[types.TextContent(type="text", text="partially applied")], is_error=True
        )
    if value == "rpc":
        raise MCPError(code=-32603, message="fixture protocol error")
    return types.CallToolResult(content=[types.TextContent(type="text", text=value)])


if len(sys.argv) == 2:
    server.run()
else:
    import uvicorn

    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        listener.listen()
        app = server.streamable_http_app(stateless_http=True)
        instance = uvicorn.Server(uvicorn.Config(app, log_level="error"))
        Path(sys.argv[2]).write_text(str(listener.getsockname()[1]), encoding="ascii")
        instance.run(sockets=[listener])
