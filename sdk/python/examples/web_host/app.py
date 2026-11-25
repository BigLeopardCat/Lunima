"""Run with uvicorn app:create_app --factory --app-dir sdk/python/examples/web_host."""

import json
import os
from contextlib import asynccontextmanager
from pathlib import Path
from secrets import compare_digest

from domains import DOMAINS, domain_tools
from starlette.applications import Starlette
from starlette.exceptions import HTTPException
from starlette.requests import Request
from starlette.responses import JSONResponse, StreamingResponse
from starlette.routing import Route

from lunima import (
    ApprovalRule,
    Conflict,
    Context,
    ContextPolicy,
    ExecutionLimits,
    Grant,
    NotFound,
    Runtime,
)
from lunima.chat_completions import ChatCompletionsModel


def create_app() -> Starlette:
    domain_name = os.environ.get("LUNIMA_DOMAIN", "equipment")
    domain = DOMAINS[domain_name]
    workspace = Path(os.environ["LUNIMA_WEB_DATA"])
    workspace.mkdir(exist_ok=True, parents=True)
    credentials = {
        subject: os.environ[f"LUNIMA_{subject.upper()}_TOKEN"].encode()
        for subject in ("reader", "operator")
    }
    if not all(credentials.values()) or len(set(credentials.values())) != len(credentials):
        raise ValueError("Set distinct, nonempty reader and operator tokens")
    model = ChatCompletionsModel(
        base_url=os.environ["LUNIMA_MODEL_URL"],
        model=os.environ["LUNIMA_MODEL"],
        api_key=os.environ["LUNIMA_MODEL_KEY"],
        allow_clarification=True,
    )
    pg = os.environ.get("LUNIMA_WEB_POSTGRES")

    @asynccontextmanager
    async def lifespan(app):
        async with Runtime(
            **({"postgres": pg} if pg else {"sqlite": workspace / "tasks.sqlite"}),
            model=model,
            completion=model.accept_text,
            context_policy=ContextPolicy(history_turns=4, max_bytes=8192),
            system_instructions=domain.instructions,
            tools=domain_tools(domain, workspace / "business.sqlite"),
        ) as runtime:
            policy_ctx = Context(domain_name, "operator", "configuration", domain_name)
            policy = await runtime.approval_policy(policy_ctx)
            rule = ApprovalRule(domain.write)
            if rule not in policy.rules:
                await runtime.set_approval_policy(
                    policy_ctx, [*policy.rules, rule], expected_revision=policy.revision
                )
            yield {"runtime": runtime}

    def identity(request: Request) -> Context:
        scheme, _, token = request.headers.get("authorization", "").partition(" ")
        if scheme.lower() == "bearer":
            for subject, secret in credentials.items():
                if compare_digest(token.encode(), secret):
                    room = str(request.path_params["room"])
                    return Context(domain_name, subject, room, domain_name)
        raise HTTPException(401, "Authentication required")

    async def body(request: Request, allowed: set[str]) -> dict:
        data = bytearray()
        async for chunk in request.stream():
            data.extend(chunk)
            if len(data) > 16384:
                raise HTTPException(413, "Request too large")
        try:
            values = json.loads(data)
        except (ValueError, UnicodeDecodeError) as exc:
            raise HTTPException(400, "Invalid JSON") from exc
        if not isinstance(values, dict) or set(values) != allowed:
            raise HTTPException(400, "Expected fields: " + ", ".join(sorted(allowed)))
        for name, value in values.items():
            if name == "version":
                valid = type(value) is int and 1 <= value <= 2**63 - 1
            elif name == "allow":
                valid = type(value) is bool
            else:
                valid = isinstance(value, str) and bool(value.strip())
            if not valid:
                raise HTTPException(400, "Invalid " + name)
        return values

    async def submit(request):
        ctx = identity(request)
        values = await body(request, {"goal", "command_id"})
        resource = f"{ctx.tenant}/{ctx.subject}"
        grants = [Grant(domain.read, resource), Grant("context.history", ctx.conversation)]
        if ctx.subject == "operator":
            grants.append(Grant(domain.write, resource))
        task = await request.state.runtime.submit(
            ctx,
            values["goal"],
            grants=grants,
            command_id=values["command_id"],
            limits=ExecutionLimits(max_tool_calls=12),
        )
        return JSONResponse({"task": task.id}, status_code=202)

    def scoped_task(request):
        return request.state.runtime.task(identity(request), str(request.path_params["task"]))

    async def snapshot(request):
        state = await scoped_task(request).snapshot()
        keys = (
            "id",
            "version",
            "state",
            "artifact",
            "problem",
            "waiting_on",
            "input_requests",
            "cursor",
        )
        return JSONResponse({k: state.get(k) for k in keys})

    async def events(request):
        task = scoped_task(request)
        await task.snapshot()  # Resolve scope before committing the streaming response headers.
        try:
            after = int(request.headers.get("last-event-id", "0"))
            if not 0 <= after <= 2**63 - 1:
                raise ValueError
        except ValueError as exc:
            raise HTTPException(400, "Invalid Last-Event-ID") from exc

        async def stream():
            async for event in task.stream(after=after):
                yield f"id: {event['sequence']}\ndata: {json.dumps(event)}\n\n"

        return StreamingResponse(
            stream(), media_type="text/event-stream", headers={"Cache-Control": "no-cache"}
        )

    async def steer(request):
        task = scoped_task(request)
        values = await body(request, {"text", "version", "command_id"})
        return JSONResponse(await task.steer(**values))

    async def reply(request):
        task = scoped_task(request)
        values = await body(request, {"request", "text", "version", "command_id"})
        return JSONResponse(await task.reply(**values))

    async def cancel(request):
        task = scoped_task(request)
        values = await body(request, {"version", "command_id"})
        return JSONResponse(await task.cancel(**values))

    async def review(request):
        task = scoped_task(request)
        if task.context.subject != "operator":
            raise HTTPException(403, "Reviewer permission required")
        values = await body(request, {"request", "allow", "version", "command_id"})
        return JSONResponse(await task.review_action(**values))

    async def scoped_error(request, error):
        if isinstance(error, NotFound):
            return JSONResponse({"error": "Task not found"}, status_code=404)
        return JSONResponse({"error": "Version or command conflict"}, status_code=409)

    base = "/rooms/{room:uuid}/tasks"
    item = base + "/{task:uuid}"
    return Starlette(
        lifespan=lifespan,
        exception_handlers={NotFound: scoped_error, Conflict: scoped_error},
        routes=[
            Route(base, submit, methods=["POST"]),
            Route(item, snapshot),
            Route(item + "/events", events),
            Route(item + "/steer", steer, methods=["POST"]),
            Route(item + "/reply", reply, methods=["POST"]),
            Route(item + "/cancel", cancel, methods=["POST"]),
            Route(item + "/review", review, methods=["POST"]),
        ],
    )
