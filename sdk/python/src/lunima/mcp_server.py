"""Expose a host-selected Lunima context over MCP. Requires the lunima[mcp] extra."""

import hashlib
import hmac
import json
import secrets
from collections.abc import Sequence
from dataclasses import astuple
from importlib.metadata import version
from typing import Annotated, Any, Literal

from mcp import types
from mcp.server import Server, ServerRequestContext
from mcp.server.stdio import stdio_server
from pydantic import BaseModel, ConfigDict, Field, ValidationError

from .contracts import Conflict, Context, ControlReceipt, Grant, LunimaError, NotFound
from .runtime import Runtime, Task

_Text = Annotated[str, Field(min_length=1, pattern=r"\S")]
_Version = Annotated[int, Field(ge=1, le=2**63 - 1)]


class _Arguments(BaseModel):
    model_config = ConfigDict(extra="forbid", strict=True)


class _Submit(_Arguments):
    goal: _Text
    command_id: _Text


class _Handle(_Arguments):
    handle: str


class _Trace(_Handle):
    after: Annotated[int, Field(ge=0, le=2**63 - 1)] = 0
    limit: Annotated[int, Field(ge=1, le=200)] = 100


class _Cancel(_Handle):
    version: _Version
    command_id: _Text


class _Steer(_Cancel):
    text: _Text
    mode: Literal["append", "replace"] = "append"


def _result(data: dict[str, Any], *, error: bool = False) -> types.CallToolResult:
    # Older clients only present text. Both representations contain the same fields.
    return types.CallToolResult(
        content=[types.TextContent(type="text", text=json.dumps(data, ensure_ascii=False))],
        structured_content=data,
        is_error=error,
    )


def _control_receipt(receipt: ControlReceipt, command_id: str) -> dict[str, Any]:
    return {
        "task": receipt["task"],
        "version": receipt["version"],
        "state": receipt["state"],
        "cursor": receipt["cursor"],
        "command_id": command_id,
    }


def create_mcp_server(
    runtime: Runtime,
    context: Context,
    *,
    grants: Sequence[Grant] = (),
    signing_key: bytes | None = None,
    expose_results: bool = False,
) -> Server:
    """Build a server for one trusted principal and fixed set of capabilities.

    Keep a stable host-only signing key to reuse task handles after a restart.
    An omitted key gives this server instance its own temporary handles.
    """
    if signing_key is None:
        signing_key = secrets.token_bytes(32)
    if not isinstance(signing_key, bytes) or len(signing_key) < 32:
        raise ValueError("signing_key must contain at least 32 bytes")
    fixed_grants = tuple(sorted(set(grants), key=lambda grant: (grant.tool, grant.resource)))
    scope = json.dumps(
        ["lunima.mcp.v1", astuple(context), [astuple(g) for g in fixed_grants], expose_results],
        separators=(",", ":"),
        ensure_ascii=False,
    ).encode()
    handle_key = hmac.digest(signing_key, scope, "sha256")
    command_prefix = "lunima.mcp/" + hashlib.sha256(scope).hexdigest() + "/"

    def sign(task_id: str) -> str:
        return hmac.new(handle_key, task_id.encode(), "sha256").hexdigest()

    def open_task(handle: str) -> Task:
        task_id, separator, signature = handle.rpartition(".")
        if (
            not separator
            or not handle.isascii()
            or not hmac.compare_digest(sign(task_id), signature)
        ):
            raise NotFound("task handle is not valid for this host")
        return runtime.task(context, task_id)

    definitions: dict[str, tuple[type[_Arguments], str]] = {
        "lunima_submit": (_Submit, "Submit a task with this host's fixed permissions."),
        "lunima_status": (_Handle, "Read task state, version, cursor and wait reason kinds."),
        "lunima_trace": (_Trace, "Read a page of durable events without message or tool bodies."),
        "lunima_steer": (_Steer, "Append to or replace this task's goal at the given version."),
        "lunima_cancel": (_Cancel, "Cancel this task at the given version."),
    }
    if expose_results:
        definitions["lunima_result"] = (_Handle, "Read the final artifact of a completed task.")
    tools = {
        name: types.Tool(
            name=name,
            description=description,
            input_schema=model.model_json_schema(),
            annotations=types.ToolAnnotations(
                read_only_hint=name in {"lunima_status", "lunima_trace", "lunima_result"},
                idempotent_hint=True,
            ),
        )
        for name, (model, description) in definitions.items()
    }

    async def list_tools(
        _: ServerRequestContext, params: types.PaginatedRequestParams | None
    ) -> types.ListToolsResult:
        return types.ListToolsResult(tools=list(tools.values()))

    async def call_tool(
        _: ServerRequestContext, params: types.CallToolRequestParams
    ) -> types.CallToolResult:
        definition = definitions.get(params.name)
        if definition is None:
            return _result({"code": "unknown_tool"}, error=True)
        try:
            args = definition[0].model_validate(params.arguments or {})
            if isinstance(args, _Submit):
                task = await runtime.submit(
                    context,
                    args.goal,
                    grants=fixed_grants,
                    command_id=command_prefix + args.command_id,
                )
                return _result({"task": task.id, "handle": f"{task.id}.{sign(task.id)}"})
            assert isinstance(args, _Handle)
            task = open_task(args.handle)
            if isinstance(args, _Trace):
                events = await task.trace(after=args.after, limit=args.limit)
                return _result(
                    {
                        "events": events,
                        "next_after": events[-1]["sequence"] if events else args.after,
                    }
                )
            if isinstance(args, _Steer):
                receipt = await task.steer(
                    args.text,
                    version=args.version,
                    replace=args.mode == "replace",
                    command_id=command_prefix + args.command_id,
                )
                return _result(_control_receipt(receipt, args.command_id))
            if isinstance(args, _Cancel):
                receipt = await task.cancel(
                    version=args.version, command_id=command_prefix + args.command_id
                )
                return _result(_control_receipt(receipt, args.command_id))
            snapshot = await task.snapshot()
            if params.name == "lunima_result":
                if snapshot["state"] != "completed":
                    return _result(
                        {"code": "result_unavailable", "state": snapshot["state"]}, error=True
                    )
                return _result({"task": task.id, "artifact": snapshot["artifact"]})
            return _result(
                {
                    "task": task.id,
                    "state": snapshot["state"],
                    "version": snapshot["version"],
                    "cursor": snapshot["cursor"],
                    "waiting_on": [reason["kind"] for reason in snapshot.get("waiting_on", [])],
                }
            )
        except ValidationError:
            return _result({"code": "invalid_arguments"}, error=True)
        except NotFound:
            return _result({"code": "task_unavailable"}, error=True)
        except Conflict:
            return _result({"code": "conflict"}, error=True)
        except LunimaError:
            return _result({"code": "runtime_request_failed"}, error=True)

    return Server(
        "Lunima",
        version=version("lunima"),
        on_list_tools=list_tools,
        on_call_tool=call_tool,
    )


async def serve_mcp_stdio(server: Server) -> None:
    """Serve one official MCP stdio connection on the active Runtime's event loop."""
    async with stdio_server() as (reader, writer):
        await server.run(reader, writer, server.create_initialization_options())
