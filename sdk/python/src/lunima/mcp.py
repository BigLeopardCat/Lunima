"""Bind selected tools from an open official MCP client session to a Lunima host."""

from __future__ import annotations

import asyncio
import json
import math
from collections.abc import Awaitable, Callable, Mapping
from dataclasses import dataclass, replace
from typing import Any, cast

from mcp import ClientSession, types

from .contracts import Reconciliation, Tool, ToolCall, ToolDefinition
from .registry import ToolRegistry

OPERATION_META_KEY = "io.github.bigleopardcat.lunima/operation-id"
_MAX_DISCOVERY_PAGES = 256


def _reject_constant(value: str) -> None:
    raise ValueError(f"invalid JSON number: {value}")


def _json_arguments(call: ToolCall) -> dict[str, Any]:
    arguments = json.loads(call.input, parse_constant=_reject_constant)
    if not isinstance(arguments, dict):
        raise ValueError("MCP tool input must be a JSON object")
    return arguments


@dataclass(frozen=True)
class MCPToolBinding:
    """Host-owned mapping for one remote tool and one authorized resource."""

    name: str
    resource: str
    arguments: Callable[[ToolCall], dict[str, Any]] = _json_arguments
    overlap_revisions: bool = False
    reconcile: Callable[[ToolCall], Reconciliation | Awaitable[Reconciliation]] | None = None
    definition: ToolDefinition | None = None


@dataclass(frozen=True)
class MCPTools:
    """Registry and remote schemas indexed by the same local tool names."""

    registry: ToolRegistry
    definitions: dict[str, types.Tool]


def _receipt(result: types.CallToolResult, tool: str, max_bytes: int) -> str:
    if result.is_error:
        message = next(
            (c.text[:512] for c in result.content if isinstance(c, types.TextContent)), ""
        )
        raise RuntimeError(f"MCP tool {tool} returned an error: {message}")
    fields = {"content"}
    if "structured_content" in result.model_fields_set:
        fields.add("structured_content")
    receipt = result.model_dump_json(
        by_alias=True,
        include=fields,
        exclude={"content": {"__all__": {"meta": True, "resource": {"meta": True}}}},
        exclude_unset=True,
    )
    if len(receipt) > max_bytes or len(receipt.encode("utf-8")) > max_bytes:
        raise ValueError(f"MCP tool {tool} result exceeds the {max_bytes}-byte receipt limit")
    return receipt


def _bind_tool(
    session: ClientSession, binding: MCPToolBinding, timeout: float, max_bytes: int
) -> Tool:
    async def execute(call: ToolCall) -> str:
        if call.resource != binding.resource:
            raise ValueError(f"resource outside MCP binding for {call.tool}")
        arguments = await asyncio.to_thread(binding.arguments, call)
        if not isinstance(arguments, dict):
            raise ValueError("MCP tool arguments must be a JSON object")
        async with asyncio.timeout(timeout):
            # One protocol call per dispatch. Input-required responses and remote failures go
            # through Core's receipt handling. Only the host may authorize another operation.
            meta = cast(types.RequestParamsMeta, {OPERATION_META_KEY: call.operation})
            result = await session.call_tool(binding.name, arguments, meta=meta)
        return _receipt(result, binding.name, max_bytes)

    def reconcile(call: ToolCall) -> Reconciliation | Awaitable[Reconciliation]:
        if binding.reconcile is not None:
            return binding.reconcile(call)
        return Reconciliation.unknown("no authoritative MCP receipt lookup for this operation")

    return Tool(
        execute,
        overlap_revisions=binding.overlap_revisions,
        reconcile=reconcile,
        resources=(binding.resource,),
    )


async def bind_mcp_tools(
    session: ClientSession,
    bindings: Mapping[str, MCPToolBinding],
    *,
    timeout: float = 30.0,
    max_result_bytes: int = 256 * 1024,
) -> MCPTools:
    """Discover the server's schemas and bind only the named capabilities. The caller owns the session."""
    if not math.isfinite(timeout) or timeout <= 0:
        raise ValueError("timeout must be positive and finite")
    if not 1 <= max_result_bytes <= 1024 * 1024:
        raise ValueError("max_result_bytes must be between 1 and 1048576")
    registry = ToolRegistry()
    selected = dict(bindings)
    for alias, binding in selected.items():
        if not binding.name.strip() or not binding.resource.strip():
            raise ValueError("MCP tool and resource names must be nonempty")
        registry.include({alias: _bind_tool(session, binding, timeout, max_result_bytes)})
    wanted = {binding.name for binding in selected.values()}
    listed: dict[str, types.Tool] = {}
    if wanted:
        cursor: str | None = None
        seen_cursors: set[str] = set()
        async with asyncio.timeout(timeout):
            while True:
                page = await session.list_tools(params=types.PaginatedRequestParams(cursor=cursor))
                for tool in page.tools:
                    if tool.name in wanted:
                        if tool.name in listed:
                            raise ValueError(f"ambiguous MCP tool name: {tool.name}")
                        listed[tool.name] = tool
                cursor = page.next_cursor
                if cursor is None:
                    break
                if cursor in seen_cursors:
                    raise ValueError("MCP tools/list pagination repeated a cursor")
                if len(seen_cursors) + 1 >= _MAX_DISCOVERY_PAGES:
                    raise ValueError(
                        f"MCP tools/list pagination exceeds {_MAX_DISCOVERY_PAGES} pages"
                    )
                seen_cursors.add(cursor)
    missing = wanted - listed.keys()
    if missing:
        raise ValueError(f"MCP tools not advertised: {', '.join(sorted(missing))}")
    definitions = {alias: listed[binding.name] for alias, binding in selected.items()}
    tools = {}
    for alias, binding in selected.items():
        remote = definitions[alias]
        local = binding.definition
        # A custom mapper may accept plain text or a completely different local schema.
        if local is None and binding.arguments is _json_arguments:
            local = ToolDefinition(
                description=remote.description
                if remote.description and remote.description.strip()
                else remote.name,
                input_schema=remote.input_schema,
                effect="unknown",
                receipt="A successful MCP call returns the server's content and optional structured result.",
            )
        tools[alias] = replace(registry[alias], definition=local)
    return MCPTools(ToolRegistry(tools), definitions)
