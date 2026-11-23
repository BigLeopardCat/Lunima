"""A separate Python host, with identity and permissions set before serving stdio."""

import asyncio
import os
import sys
from pathlib import Path

from lunima import ApprovalRule, Context, Decision, Grant, Runtime, Tool
from lunima.mcp_server import create_mcp_server, serve_mcp_stdio


def model(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    if task["goal"] == "host-only":
        return Decision.ask("host-private question")
    resource = "reviewed" if "review" in task["goal"] else "public"
    return Decision.act("fixture.echo", resource, task["goal"])


async def main():
    directory, tenant, subject, preset = sys.argv[1:]
    files = Path(directory)
    ctx = Context(tenant, subject, "host-chat", "host-agent")
    url = os.getenv("LUNIMA_TEST_DATABASE_URL")
    database = {"postgres": url} if url else {"sqlite": files / "state.sqlite"}

    def tool(call):
        with (files / "calls.txt").open("a", encoding="utf-8") as stream:
            stream.write(call.operation + "\n")
        return call.input

    async with Runtime(
        model=model,
        tools={"fixture.echo": Tool(tool)},
        system_instructions="host-secret",
        **database,
    ) as runtime:
        policy = await runtime.approval_policy(ctx)
        if not policy.rules:
            await runtime.set_approval_policy(
                ctx, [ApprovalRule("fixture.echo", "reviewed")], expected_revision=policy.revision
            )
        host_task = await runtime.submit(
            ctx, "host-only", grants=[Grant("fixture.echo", "private")], command_id="host-owned"
        )
        (files / "host-task.txt").write_text(host_task.id, encoding="utf-8")
        grants = [Grant("fixture.echo", resource) for resource in ("public", "reviewed")]
        server = create_mcp_server(
            runtime,
            ctx,
            grants=grants if preset != "empty" else [],
            expose_results=preset != "empty",
            signing_key=None if preset == "ephemeral" else b"test fixture host-only signing key",
        )
        await serve_mcp_stdio(server)


if __name__ == "__main__":
    asyncio.run(main())
