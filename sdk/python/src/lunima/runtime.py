"""Asynchronous host for the Rust process bundled with this package."""

from __future__ import annotations

import asyncio
import inspect
import json
import os
import subprocess
from collections.abc import AsyncIterator, Mapping, Sequence
from dataclasses import asdict
from importlib.metadata import distribution
from pathlib import Path
from types import TracebackType
from typing import Any, Callable
from uuid import uuid4

from .context import ContextPolicy
from .contracts import (
    ApprovalPolicy,
    ApprovalRule,
    CompletionPolicy,
    Conflict,
    ContactReceipt,
    Context,
    ControlReceipt,
    ConversationDirectory,
    ConversationPage,
    Decision,
    Event,
    ExecutionLimits,
    Finding,
    FirstDispatchTiming,
    Grant,
    Interest,
    LunimaError,
    MemoryScope,
    Model,
    ModelRateLimited,
    NotFound,
    Observation,
    Peer,
    Reconciliation,
    RuntimeMetrics,
    Snapshot,
    SystemInstructions,
    Tool,
    ToolCall,
    TraceEvent,
)
from .registry import ToolRegistry

FRAME_LIMIT = 8 * 1024 * 1024
_PROTOCOL = 5


def _runtime_binary() -> Path:
    """Resolve the executable owned by this installed distribution."""
    name = "lunima-python-runtime" + (".exe" if os.name == "nt" else "")
    package = distribution("lunima")
    for file in package.files or ():
        path = Path(str(package.locate_file(file)))
        if path.name == name and path.is_file():
            return path
    raise LunimaError("the installed lunima distribution is missing its native runtime")


def _command_id(value: str | None) -> str:
    if value is None:
        return str(uuid4())
    if not value.strip():
        raise ValueError("command_id must not be blank")
    return value


async def _invoke(callback: Callable[..., Any], *arguments: Any) -> Any:
    if inspect.iscoroutinefunction(callback):
        return await callback(*arguments)
    result = await asyncio.to_thread(callback, *arguments)
    return await result if inspect.isawaitable(result) else result


class Runtime:
    """One scheduler owner per database. Use as an async context manager."""

    def __init__(
        self,
        *,
        model: Model,
        tools: Mapping[str, Tool],
        sqlite: str | Path | None = None,
        postgres: str | None = None,
        workers: int = 4,
        completion: CompletionPolicy | None = None,
        system_instructions: SystemInstructions | None = None,
        context_policy: ContextPolicy | None = None,
    ) -> None:
        if (sqlite is None) == (postgres is None):
            raise ValueError("choose one SQLite file or PostgreSQL URL")
        if sqlite is not None and str(sqlite) in ("", ":memory:"):
            raise ValueError("the scheduler requires a persistent SQLite file")
        if not 1 <= workers <= 256:
            raise ValueError("workers must be between 1 and 256")
        self._database = (
            {"sqlite": str(Path(sqlite).resolve())}
            if sqlite is not None
            else {"postgres": postgres}
        )
        self._model, self._tools, self._workers = model, ToolRegistry(tools), workers
        self._completion = completion
        if (
            system_instructions is not None
            and not isinstance(system_instructions, str)
            and not callable(system_instructions)
        ):
            raise TypeError("system_instructions must be text or a resolver")
        self._system_instructions = system_instructions
        self._context_policy = context_policy
        self._process: asyncio.subprocess.Process | None = None
        self._opening = False
        self._close_task: asyncio.Task[None] | None = None
        self._reader: asyncio.Task[None] | None = None
        self._requests: dict[int, asyncio.Future[Any]] = {}
        self._callbacks: set[asyncio.Task[None]] = set()
        self._sequence = 0
        self._cursor = 0
        self._watch: asyncio.Task[None] | None = None
        self._closing = False

    async def __aenter__(self) -> Runtime:
        if self._opening or self._process is not None:
            raise RuntimeError("runtime already open")
        binary = _runtime_binary()
        self._opening = True
        try:
            self._process = await asyncio.create_subprocess_exec(
                binary,
                stdin=asyncio.subprocess.PIPE,
                stdout=asyncio.subprocess.PIPE,
                limit=FRAME_LIMIT + 1,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
        finally:
            self._opening = False
        self._close_task = None
        self._closing = False
        self._cursor = 0
        self._writer_lock = asyncio.Lock()
        ready: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        self._requests[0] = ready
        self._reader = asyncio.create_task(self._read(), name="lunima-transport")
        try:
            await self._send(
                {
                    "protocol": _PROTOCOL,
                    "database": self._database,
                    "workers": self._workers,
                    "custom_completion": self._completion is not None,
                    "tools": list(self._tools),
                    "definitions": {
                        name: asdict(tool.definition)
                        for name, tool in self._tools.items()
                        if tool.definition is not None
                    },
                    "resources": {
                        name: sorted(tool.resources)
                        for name, tool in self._tools.items()
                        if tool.resources is not None
                    },
                    "overlap": [k for k, v in self._tools.items() if v.overlap_revisions],
                    "reconcile": [k for k, v in self._tools.items() if v.reconcile is not None],
                }
            )
            if (await ready)["protocol"] != _PROTOCOL:
                raise LunimaError("incompatible Lunima runtime")
        except BaseException:
            await self.close()
            raise
        return self

    async def __aexit__(
        self,
        exc_type: type[BaseException] | None,
        exc: BaseException | None,
        traceback: TracebackType | None,
    ) -> None:
        await self.close()

    async def close(self) -> None:
        if self._process is None:
            return
        if self._close_task is None:
            self._close_task = asyncio.create_task(self._close_process())
        await asyncio.shield(self._close_task)

    async def _close_process(self) -> None:
        self._closing = True
        process = self._process
        assert process is not None and process.stdin is not None and self._reader is not None
        process.stdin.close()
        try:
            await asyncio.wait_for(process.wait(), 5)
        except TimeoutError:
            process.kill()
            await process.wait()
        await self._reader
        pending = list(self._callbacks)
        for callback in pending:
            callback.cancel()
        await asyncio.gather(*pending, return_exceptions=True)
        if self._watch is not None:
            await asyncio.gather(self._watch, return_exceptions=True)
        self._watch = None
        self._process = None

    async def _send(self, message: dict[str, Any]) -> None:
        data = json.dumps(
            message, ensure_ascii=False, allow_nan=False, separators=(",", ":")
        ).encode("utf-8")
        if len(data) > FRAME_LIMIT:
            raise LunimaError("SDK message exceeds 8 MiB")
        async with self._writer_lock:
            if (
                self._process is None
                or self._process.stdin is None
                or self._closing
                or self._process.stdin.is_closing()
            ):
                raise LunimaError("runtime is closed")
            try:
                self._process.stdin.write(data + b"\n")
                await self._process.stdin.drain()
            except OSError as error:
                raise LunimaError("lost the runtime transport") from error

    async def _read(self) -> None:
        process = self._process
        assert process is not None and process.stdout is not None and process.stdin is not None
        reason = "runtime closed"
        try:
            while line := await process.stdout.readline():
                msg = json.loads(line)
                if "callback" in msg:
                    handler = asyncio.create_task(
                        self._callback(msg), name="lunima-" + msg["method"]
                    )
                    self._callbacks.add(handler)
                    handler.add_done_callback(self._callbacks.discard)
                    continue
                future = self._requests.pop(msg["id"], None)
                if future is None or future.done():
                    continue
                if "error" in msg:
                    error = {"conflict": Conflict, "not_found": NotFound}.get(
                        msg.get("code"), LunimaError
                    )
                    future.set_exception(error(msg["error"]))
                else:
                    future.set_result(msg["value"])
        except (OSError, KeyError, ValueError) as error:
            reason = f"runtime transport failed: {error}"
            process.stdin.close()
        finally:
            self._closing = True
            for handler in self._callbacks:
                handler.cancel()
            for future in self._requests.values():
                if not future.done():
                    future.set_exception(LunimaError(reason))
            self._requests.clear()

    async def _callback(self, msg: dict[str, Any]) -> None:
        reply = {"reply": msg["callback"]}
        try:
            method, args = msg["method"], msg["args"]
            if method == "model":
                instructions = self._system_instructions
                if callable(instructions):
                    if not args.get("context"):
                        raise LunimaError("system instruction resolution requires a scoped task")
                    instructions = await _invoke(instructions, Context(**args["context"]))
                if instructions is not None:
                    if not isinstance(instructions, str):
                        raise TypeError("system instruction resolver must return text or None")
                    args["system_instructions"] = instructions
                if self._context_policy is not None:
                    await self._context_policy.assemble(args, self.history)
                decision = await _invoke(self._model, args)
                if not isinstance(decision, Decision):
                    raise TypeError("model must return a Decision")
                reply["value"] = decision.value
            elif method == "completion":
                if self._completion is None:
                    raise LunimaError("no completion policy registered")
                if await _invoke(self._completion, args["task"], args["candidate"]) is not None:
                    raise TypeError("completion policy must return None or raise an exception")
                reply["value"] = None
            else:
                ctx = Context(**args.pop("context"))

                async def progress(text: str) -> bool:
                    return await self._command(
                        "progress",
                        ctx,
                        task=args["task"],
                        version=args["version"],
                        operation=args["operation"],
                        text=text,
                    )

                call = ToolCall(**args, context=ctx, progress=progress)
                tool = self._tools[call.tool]
                if method == "execute":
                    output = await _invoke(tool.execute, call)
                    if not isinstance(output, str):
                        raise TypeError("tool must return a string receipt")
                    reply["value"] = output
                else:
                    if tool.reconcile is None:
                        raise LunimaError(f"receipt lookup is unavailable for {call.tool}")
                    reconciled = await _invoke(tool.reconcile, call)
                    if not isinstance(reconciled, Reconciliation):
                        raise TypeError("receipt lookup must return a Reconciliation")
                    reply["value"] = reconciled.value
            await self._send(reply)
        except asyncio.CancelledError:
            if self._closing:
                raise
            await self._callback_error(msg["callback"], "Python callback cancelled")
        except TimeoutError as error:
            await self._callback_error(
                msg["callback"], str(error) or "Python callback timed out", kind="timeout"
            )
        except Exception as error:
            kind = (
                "rate_limited"
                if msg["method"] == "model" and isinstance(error, ModelRateLimited)
                else None
            )
            await self._callback_error(
                msg["callback"], str(error) or type(error).__name__, kind=kind
            )

    async def _callback_error(
        self, callback: int, message: str, *, kind: str | None = None
    ) -> None:
        if not self._closing:
            try:
                await self._send({"reply": callback, "error": message[:8192], "error_kind": kind})
            except (LunimaError, OSError):
                pass

    async def _request(self, method: str, **payload: Any) -> Any:
        if self._process is None or self._closing:
            raise LunimaError("runtime is closed")
        self._sequence += 1
        key = self._sequence
        future: asyncio.Future[Any] = asyncio.get_running_loop().create_future()
        self._requests[key] = future
        try:
            await self._send({"id": key, "method": method, **payload})
            return await future
        finally:
            self._requests.pop(key, None)

    async def _command(self, method: str, ctx: Context, **payload: Any) -> Any:
        return await self._request(method, context=asdict(ctx), **payload)

    async def _refresh(self) -> None:
        self._cursor = await self._request("watch", after=self._cursor)

    async def _changed(self, cursor: int) -> None:
        if self._cursor != cursor:
            return
        if self._watch is None or self._watch.done():
            self._watch = asyncio.create_task(self._refresh())
        await asyncio.shield(self._watch)

    def task(self, ctx: Context, task_id: str) -> Task:
        """Reopen a scoped task handle, including after process restart."""
        return Task(self, ctx, task_id)

    async def history(
        self, ctx: Context, *, before: str | None = None, limit: int = 20
    ) -> ConversationPage:
        """Read visible turns oldest first within a page. Use next_before to fetch older turns."""
        if not 1 <= limit <= 100:
            raise ValueError("history limit must be between 1 and 100")
        return await self._command("history", ctx, before=before, limit=limit)

    async def conversations(
        self, ctx: Context, *, before: str | None = None, limit: int = 20
    ) -> ConversationDirectory:
        """List visible room titles and states for this tenant, subject and agent, newest room first."""
        if not 1 <= limit <= 100 or before == "":
            raise ValueError("invalid conversation directory bounds")
        return await self._command("conversations", ctx, before=before, limit=limit)

    async def send_conversation_message(
        self, ctx: Context, task: str, *, version: int, operation: str, destination: str, text: str
    ) -> str:
        """Deliver the current conversation.send operation and return the recipient turn ID."""
        return await self._command(
            "send_conversation_message",
            ctx,
            task=task,
            version=version,
            operation=operation,
            destination=destination,
            text=text,
        )

    async def conversation_message_receipt(
        self, ctx: Context, task: str, *, operation: str
    ) -> str | None:
        """Read the turn ID for an existing delivery without creating another message."""
        return await self._command(
            "conversation_message_receipt", ctx, task=task, operation=operation
        )

    async def metrics(self) -> RuntimeMetrics:
        """Sample this scheduler owner's capacity and cumulative callback counters."""
        return await self._request("metrics")

    async def submit(
        self,
        ctx: Context,
        goal: str,
        *,
        grants: Sequence[Grant] = (),
        peers: Sequence[Peer] = (),
        command_id: str | None = None,
        pause_before: str | None = None,
        required_delivery: Grant | None = None,
        limits: ExecutionLimits | None = None,
    ) -> Task:
        task_id = await self._command(
            "submit",
            ctx,
            command=_command_id(command_id),
            goal=goal,
            grants=[asdict(g) for g in grants],
            peers=[asdict(p) for p in peers],
            pause_before=pause_before,
            required_delivery=asdict(required_delivery) if required_delivery else None,
            limits=asdict(limits or ExecutionLimits()),
        )
        return self.task(ctx, task_id)

    async def approval_policy(self, ctx: Context) -> ApprovalPolicy:
        """Read the confirmation rules for the trusted tenant and subject."""
        stored = await self._command("approval_policy", ctx)
        return ApprovalPolicy(stored["revision"], tuple(ApprovalRule(**r) for r in stored["rules"]))

    async def set_approval_policy(
        self, ctx: Context, rules: Sequence[ApprovalRule], *, expected_revision: int
    ) -> ApprovalPolicy:
        """Replace this principal's rules. The expected revision is zero for an empty policy."""
        stored = await self._command(
            "set_approval_policy",
            ctx,
            rules=[asdict(r) for r in rules],
            expected_revision=expected_revision,
        )
        return ApprovalPolicy(stored["revision"], tuple(ApprovalRule(**r) for r in stored["rules"]))

    async def change_memory(
        self,
        ctx: Context,
        *,
        source_task: str,
        topic: str,
        key: str,
        value: str | None,
        expected_revision: int,
        command_id: str | None = None,
        scope: MemoryScope = "subject",
    ) -> int:
        change = dict(
            source_task=source_task,
            topic=topic,
            key=key,
            value=value,
            expected_revision=expected_revision,
        )
        return await self._command(
            "memory", ctx, scope=scope, command=_command_id(command_id), change=change
        )

    async def memory_revision(
        self, ctx: Context, topic: str, key: str, *, scope: MemoryScope = "subject"
    ) -> int:
        return await self._command("memory_revision", ctx, scope=scope, topic=topic, key=key)

    async def memories(
        self,
        ctx: Context,
        topic: str,
        *,
        after: str | None = None,
        limit: int = 50,
        scope: MemoryScope = "subject",
    ) -> list[dict]:
        return await self._command(
            "memories", ctx, scope=scope, topic=topic, after=after, limit=limit
        )

    async def schedule(
        self,
        ctx: Context,
        *,
        source: str,
        event_id: str,
        due_at_ms: int,
        goal: str,
        grants: Sequence[Grant] = (),
        background: bool = False,
    ) -> dict:
        occurrence = dict(
            source=source,
            event_id=event_id,
            due_at_ms=due_at_ms,
            goal=goal,
            grants=[asdict(g) for g in grants],
        )
        return await self._command("schedule", ctx, occurrence=occurrence, background=background)

    async def revoke(self, ctx: Context, source: str, event_id: str) -> dict:
        return await self._command("revoke", ctx, source=source, event_id=event_id)

    async def interest(self, ctx: Context, topic: str) -> dict:
        return await self._command("interest", ctx, topic=topic)

    async def set_interest(
        self, ctx: Context, topic: str, interest: Interest | None, *, expected_revision: int
    ) -> dict:
        """Save explicit consent, or pass None to withdraw outstanding checks for the topic."""
        return await self._command(
            "set_interest",
            ctx,
            topic=topic,
            expected_revision=expected_revision,
            interest=asdict(interest) if interest is not None else None,
        )

    async def schedule_interest(
        self, ctx: Context, topic: str, *, revision: int, event_id: str, due_at_ms: int
    ) -> dict:
        return await self._command(
            "schedule_interest",
            ctx,
            topic=topic,
            revision=revision,
            event_id=event_id,
            due_at_ms=due_at_ms,
        )

    async def contact_receipt(self, ctx: Context, topic: str, event_id: str) -> ContactReceipt:
        return await self._command("contact_receipt", ctx, topic=topic, event_id=event_id)

    async def record_interest_observation(
        self,
        ctx: Context,
        topic: str,
        *,
        revision: int,
        event_id: str,
        observation: Observation,
        finding: Finding | None = None,
    ) -> ContactReceipt:
        """Record evidence acquired by the authenticated host and evaluate a proposed finding."""
        return await self._command(
            "record_interest_observation",
            ctx,
            topic=topic,
            revision=revision,
            event_id=event_id,
            observation=observation,
            finding=finding,
        )

    async def occurrence(self, ctx: Context, source: str, event_id: str) -> dict:
        return await self._command("occurrence", ctx, source=source, event_id=event_id)

    async def inbox(
        self, ctx: Context, *, before: int | None = None, limit: int = 50
    ) -> list[dict]:
        """Read the authenticated subject's inbox across their conversations and agents."""
        return await self._command("inbox", ctx, before=before, limit=limit)


class Task:
    def __init__(self, runtime: Runtime, context: Context, task_id: str) -> None:
        self.runtime, self.context, self.id = runtime, context, task_id

    async def trace(self, *, after: int = 0, limit: int = 100) -> list[TraceEvent]:
        """Read durable, payload-free metadata. Resume after the last sequence received."""
        if after < 0 or not 1 <= limit <= 200:
            raise ValueError("trace requires a nonnegative cursor and a limit between 1 and 200")
        return await self.runtime._command(
            "trace", self.context, task=self.id, after=after, limit=limit
        )

    async def snapshot(self) -> Snapshot:
        return await self.runtime._command("snapshot", self.context, task=self.id)

    async def timing(self, *, version: int | None = None) -> FirstDispatchTiming:
        """Read durable first-dispatch milestones for one authorized goal version."""
        return await self.runtime._command("timing", self.context, task=self.id, version=version)

    async def events(self, *, after: int = 0, limit: int = 100) -> list[Event]:
        return await self.runtime._command(
            "events", self.context, task=self.id, after=after, limit=limit
        )

    async def stream(self, *, after: int = 0) -> AsyncIterator[Event]:
        """Yield committed events in order through the terminal snapshot, resuming after a cursor."""
        while True:
            cursor = self.runtime._cursor
            page = await self.events(after=after)
            if page:
                for event in page:
                    after = event["sequence"]
                    yield event
                continue
            snapshot = await self.snapshot()
            if snapshot["cursor"] > after:
                continue
            if snapshot["state"] in ("completed", "failed", "cancelled"):
                return
            await self.runtime._changed(cursor)

    async def plan_history(self, version: int, *, after: int = 0, limit: int = 32) -> list[dict]:
        return await self.runtime._command(
            "plan_history", self.context, task=self.id, version=version, after=after, limit=limit
        )

    async def control(
        self, change: str | dict, *, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        return await self.runtime._command(
            "control",
            self.context,
            task=self.id,
            command=_command_id(command_id),
            version=version,
            change=change,
        )

    async def set_limits(
        self, limits: ExecutionLimits, *, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        """Replace the task's limits and resume a hold if the new policy permits."""
        return await self.control(
            {"SetLimits": asdict(limits)}, version=version, command_id=command_id
        )

    async def review_action(
        self, request: str, *, allow: bool, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        """Approve or decline one exact tool action for the current goal version."""
        return await self.control(
            {"ReviewAction": {"request": request, "allow": allow}},
            version=version,
            command_id=command_id,
        )

    async def release(self, *, version: int, command_id: str | None = None) -> ControlReceipt:
        """Release a pending pre-dispatch checkpoint."""
        return await self.control("Release", version=version, command_id=command_id)

    async def decide(
        self, request: str, *, allow: bool, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        """Approve or decline the exact proposed delivery for this goal version."""
        return await self.control(
            {"Decide": {"request": request, "allow": allow}}, version=version, command_id=command_id
        )

    async def set_priority(
        self, *, urgent: bool, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        return await self.control(
            {"SetPriority": {"urgent": urgent}}, version=version, command_id=command_id
        )

    async def steer(
        self, text: str, *, version: int, replace: bool = False, command_id: str | None = None
    ) -> ControlReceipt:
        return await self.control(
            {"Steer": {"mode": "replace" if replace else "append", "text": text}},
            version=version,
            command_id=command_id,
        )

    async def cancel(self, *, version: int, command_id: str | None = None) -> ControlReceipt:
        return await self.control("Cancel", version=version, command_id=command_id)

    async def reply(
        self, request: str, text: str, *, version: int, command_id: str | None = None
    ) -> ControlReceipt:
        return await self.control(
            {"Reply": {"request": request, "text": text}}, version=version, command_id=command_id
        )

    async def recheck(self, operation: str) -> Snapshot:
        return await self.runtime._command(
            "recheck", self.context, task=self.id, operation=operation
        )

    async def wait(
        self,
        *,
        states: Sequence[str] = ("completed", "failed", "cancelled"),
        timeout: float | None = None,
    ) -> Snapshot:
        """Suspend this coroutine until a requested state. A timeout leaves the task running."""
        async with asyncio.timeout(timeout):
            while True:
                cursor = self.runtime._cursor
                snapshot = await self.snapshot()
                if snapshot["state"] in states or snapshot["state"] in (
                    "completed",
                    "failed",
                    "cancelled",
                ):
                    return snapshot
                await self.runtime._changed(cursor)
