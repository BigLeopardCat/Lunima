"""Asynchronous host for the Rust process bundled with this package."""
from __future__ import annotations

import asyncio
import inspect
import json
import os
import subprocess
from collections.abc import Mapping, Sequence
from dataclasses import asdict
from pathlib import Path
from uuid import uuid4

from .contracts import (Conflict, Context, Decision, Grant, LunimaError, Model, NotFound,
                        Peer, Reconciliation, Snapshot, Tool, ToolCall)

FRAME_LIMIT = 8 * 1024 * 1024


async def _invoke(callback, argument):
    if inspect.iscoroutinefunction(callback):
        return await callback(argument)
    result = await asyncio.to_thread(callback, argument)
    return await result if inspect.isawaitable(result) else result


class Runtime:
    """One scheduler owner per database. Use as an async context manager."""

    def __init__(self, *, model: Model, tools: Mapping[str, Tool],
                 sqlite: str | Path | None = None, postgres: str | None = None, workers: int = 4):
        if (sqlite is None) == (postgres is None):
            raise ValueError("choose one SQLite file or PostgreSQL URL")
        if sqlite is not None and str(sqlite) in ("", ":memory:"):
            raise ValueError("the scheduler requires a persistent SQLite file")
        if not 1 <= workers <= 256:
            raise ValueError("workers must be between 1 and 256")
        self._database = {"sqlite": str(Path(sqlite).resolve())} if sqlite is not None else {"postgres": postgres}
        self._model, self._tools, self._workers = model, dict(tools), workers
        self._process = None
        self._opening = False
        self._close_task = None
        self._reader = None
        self._requests = {}
        self._callbacks = set()
        self._sequence = 0
        self._cursor = 0
        self._watch = None
        self._closing = False

    async def __aenter__(self) -> Runtime:
        if self._opening or self._process is not None:
            raise RuntimeError("runtime already open")
        binary = Path(__file__).with_name("lunima-python-runtime" + (".exe" if os.name == "nt" else ""))
        self._opening = True
        try:
            self._process = await asyncio.create_subprocess_exec(
                binary, stdin=asyncio.subprocess.PIPE, stdout=asyncio.subprocess.PIPE, limit=FRAME_LIMIT + 1,
                creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            )
        finally:
            self._opening = False
        self._close_task = None
        self._closing = False
        self._cursor = 0
        self._writer_lock = asyncio.Lock()
        ready = asyncio.get_running_loop().create_future()
        self._requests[0] = ready
        self._reader = asyncio.create_task(self._read(), name="lunima-transport")
        try:
            await self._send({"protocol": 1, "database": self._database, "workers": self._workers,
                              "overlap": [k for k, v in self._tools.items() if v.overlap_revisions],
                              "reconcile": [k for k, v in self._tools.items() if v.reconcile is not None]})
            if (await ready)["protocol"] != 1:
                raise LunimaError("incompatible Lunima runtime")
        except BaseException:
            await self.close()
            raise
        return self

    async def __aexit__(self, *_):
        await self.close()

    async def close(self):
        if self._process is None:
            return
        if self._close_task is None:
            self._close_task = asyncio.create_task(self._close_process())
        await asyncio.shield(self._close_task)

    async def _close_process(self):
        self._closing = True
        process = self._process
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

    async def _send(self, message):
        data = json.dumps(message, ensure_ascii=False, allow_nan=False, separators=(",", ":")).encode("utf-8")
        if len(data) > FRAME_LIMIT:
            raise LunimaError("SDK message exceeds 8 MiB")
        async with self._writer_lock:
            if self._process is None or self._closing or self._process.stdin.is_closing():
                raise LunimaError("runtime is closed")
            self._process.stdin.write(data + b"\n")
            await self._process.stdin.drain()

    async def _read(self):
        reason = "runtime closed"
        try:
            while line := await self._process.stdout.readline():
                msg = json.loads(line)
                if "callback" in msg:
                    handler = asyncio.create_task(self._callback(msg), name="lunima-" + msg["method"])
                    self._callbacks.add(handler)
                    handler.add_done_callback(self._callbacks.discard)
                    continue
                future = self._requests.pop(msg["id"], None)
                if future is None or future.done():
                    continue
                if "error" in msg:
                    error = {"conflict": Conflict, "not_found": NotFound}.get(msg.get("code"), LunimaError)
                    future.set_exception(error(msg["error"]))
                else:
                    future.set_result(msg["value"])
        except (OSError, KeyError, ValueError) as error:
            reason = f"runtime transport failed: {error}"
            self._process.stdin.close()
        finally:
            self._closing = True
            for handler in self._callbacks:
                handler.cancel()
            for future in self._requests.values():
                if not future.done():
                    future.set_exception(LunimaError(reason))
            self._requests.clear()

    async def _callback(self, msg):
        reply = {"reply": msg["callback"]}
        try:
            method, args = msg["method"], msg["args"]
            if method == "model":
                decision = await _invoke(self._model, args)
                if not isinstance(decision, Decision):
                    raise TypeError("model must return a Decision")
                reply["value"] = decision.value
            else:
                ctx = Context(**args.pop("context"))
                async def progress(text):
                    return await self._command("progress", ctx, task=args["task"], version=args["version"],
                                               operation=args["operation"], text=text)
                call = ToolCall(**args, context=ctx, progress=progress)
                tool = self._tools[call.tool]
                if method == "execute":
                    output = await _invoke(tool.execute, call)
                    if not isinstance(output, str):
                        raise TypeError("tool must return a string receipt")
                    reply["value"] = output
                else:
                    reconciled = await _invoke(tool.reconcile, call)
                    if not isinstance(reconciled, Reconciliation):
                        raise TypeError("receipt lookup must return a Reconciliation")
                    reply["value"] = reconciled.value
            await self._send(reply)
        except asyncio.CancelledError:
            if self._closing:
                raise
            await self._callback_error(msg["callback"], "Python callback cancelled")
        except Exception as error:
            await self._callback_error(msg["callback"], str(error) or type(error).__name__)

    async def _callback_error(self, callback, message):
        if not self._closing:
            try:
                await self._send({"reply": callback, "error": message[:8192]})
            except (LunimaError, OSError):
                pass

    async def _request(self, method, **payload):
        if self._process is None or self._closing:
            raise LunimaError("runtime is closed")
        self._sequence += 1
        key = self._sequence
        future = asyncio.get_running_loop().create_future()
        self._requests[key] = future
        try:
            await self._send({"id": key, "method": method, **payload})
            return await future
        finally:
            self._requests.pop(key, None)

    async def _command(self, method, ctx, **payload):
        return await self._request(method, context=asdict(ctx), **payload)

    async def _refresh(self):
        self._cursor = await self._request("watch", after=self._cursor)

    async def _changed(self, cursor):
        if self._cursor != cursor:
            return
        if self._watch is None or self._watch.done():
            self._watch = asyncio.create_task(self._refresh())
        await asyncio.shield(self._watch)

    def task(self, ctx: Context, task_id: str) -> Task:
        """Reopen a scoped task handle, including after process restart."""
        return Task(self, ctx, task_id)

    async def submit(self, ctx: Context, goal: str, *, grants: Sequence[Grant] = (),
                     peers: Sequence[Peer] = (), command_id: str | None = None,
                     pause_before: str | None = None, required_delivery: Grant | None = None) -> Task:
        task_id = await self._command("submit", ctx, command=command_id or str(uuid4()), goal=goal,
                                      grants=[asdict(g) for g in grants], peers=[asdict(p) for p in peers],
                                      pause_before=pause_before, required_delivery=asdict(required_delivery) if required_delivery else None)
        return self.task(ctx, task_id)

    async def change_memory(self, ctx: Context, *, source_task: str, topic: str, key: str,
                            value: str | None, expected_revision: int, command_id: str | None = None) -> int:
        change = dict(source_task=source_task, topic=topic, key=key, value=value, expected_revision=expected_revision)
        return await self._command("memory", ctx, command=command_id or str(uuid4()), change=change)

    async def memory_revision(self, ctx: Context, topic: str, key: str) -> int:
        return await self._command("memory_revision", ctx, topic=topic, key=key)

    async def memories(self, ctx: Context, topic: str, *, after: str | None = None, limit: int = 50) -> list[dict]:
        return await self._command("memories", ctx, topic=topic, after=after, limit=limit)

    async def schedule(self, ctx: Context, *, source: str, event_id: str, due_at_ms: int,
                       goal: str, grants: Sequence[Grant] = (), background: bool = False) -> dict:
        occurrence = dict(source=source, event_id=event_id, due_at_ms=due_at_ms, goal=goal, grants=[asdict(g) for g in grants])
        return await self._command("schedule", ctx, occurrence=occurrence, background=background)

    async def revoke(self, ctx: Context, source: str, event_id: str) -> dict:
        return await self._command("revoke", ctx, source=source, event_id=event_id)

    async def occurrence(self, ctx: Context, source: str, event_id: str) -> dict:
        return await self._command("occurrence", ctx, source=source, event_id=event_id)

    async def inbox(self, ctx: Context, *, before: int | None = None, limit: int = 50) -> list[dict]:
        """Read the authenticated subject's inbox across their conversations and agents."""
        return await self._command("inbox", ctx, before=before, limit=limit)


class Task:
    def __init__(self, runtime: Runtime, context: Context, task_id: str):
        self.runtime, self.context, self.id = runtime, context, task_id

    async def snapshot(self) -> Snapshot:
        return await self.runtime._command("snapshot", self.context, task=self.id)

    async def events(self, *, after: int = 0, limit: int = 100) -> list[dict]:
        return await self.runtime._command("events", self.context, task=self.id, after=after, limit=limit)

    async def stream(self, *, after: int = 0):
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
        return await self.runtime._command("plan_history", self.context, task=self.id, version=version, after=after, limit=limit)

    async def control(self, change: str | dict, *, version: int, command_id: str | None = None) -> dict:
        return await self.runtime._command("control", self.context, task=self.id, command=command_id or str(uuid4()),
                                           version=version, change=change)

    async def steer(self, text: str, *, version: int, replace: bool = False, command_id: str | None = None) -> dict:
        return await self.control({"Steer": {"mode": "replace" if replace else "append", "text": text}},
                                  version=version, command_id=command_id)

    async def cancel(self, *, version: int, command_id: str | None = None) -> dict:
        return await self.control("Cancel", version=version, command_id=command_id)

    async def reply(self, request: str, text: str, *, version: int, command_id: str | None = None) -> dict:
        return await self.control({"Reply": {"request": request, "text": text}}, version=version, command_id=command_id)

    async def recheck(self, operation: str) -> Snapshot:
        return await self.runtime._command("recheck", self.context, task=self.id, operation=operation)

    async def wait(self, *, states: Sequence[str] = ("completed", "failed", "cancelled"),
                   timeout: float | None = None) -> Snapshot:
        """Suspend this coroutine until a requested state. A timeout leaves the task running."""
        async with asyncio.timeout(timeout):
            while True:
                cursor = self.runtime._cursor
                snapshot = await self.snapshot()
                if snapshot["state"] in states or snapshot["state"] in ("completed", "failed", "cancelled"):
                    return snapshot
                await self.runtime._changed(cursor)
