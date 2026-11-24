"""Observe a synthetic user's job preference across native runtime restarts."""

from __future__ import annotations

import argparse
import asyncio
import json
import os
import tempfile
from contextlib import asynccontextmanager
from dataclasses import asdict, replace
from pathlib import Path
from uuid import uuid4

from lunima import Conflict, Context, ContextPolicy, Decision, Grant, NotFound, Runtime

TOPIC = "job-preferences"
KEY = "remote-time-zone"
RECALL = Grant("memory.recall", TOPIC)
QUESTION = "根据我保存的时区偏好，从已有远程岗位中推荐一个。"
JOBS = {"亚洲时区": "example-asia-role", "欧洲时区": "example-europe-role"}


def readback(view):
    """Record the evidence actually supplied to the model, alongside its fixture recommendation."""
    if "memories" in view:
        raise AssertionError("unbudgeted memories reached the model alongside ContextPolicy")
    items = view["context_items"]
    preferred = next((i["text"] for i in items if i["location"] == f"{TOPIC}/{KEY}"), None)
    reply = {
        "task": view["id"],
        "context": view["context"],
        "grants": view.get("grants", []),
        "items": items,
        "recommended_job": JOBS.get(preferred),
    }
    return Decision.complete(json.dumps(reply, ensure_ascii=False))


def validate_readback(task, artifact):
    if json.loads(artifact)["task"] != task["id"]:
        raise ValueError("the callback result belongs to a different task")


async def evaluate_memory(database: dict) -> dict:
    """Run against one dedicated sqlite or postgres database using an installed SDK wheel."""
    owner = Context(f"memory-eval-{uuid4()}", "job-seeker", "remember", "assistant")
    correction = replace(owner, conversation="correct")
    forget = replace(owner, conversation="forget")
    foreign = replace(owner, subject="other-account")
    starts = []
    reads = {}
    changes = {}

    @asynccontextmanager
    async def session(phase):
        async with Runtime(
            **database,
            model=readback,
            tools={},
            context_policy=ContextPolicy(),
            completion=validate_readback,
        ) as rt:
            starts.append(phase)
            yield rt

    async def turn(rt, ctx, goal, grants=()):
        task = await rt.submit(ctx, goal, grants=grants)
        finished = await task.wait(timeout=20)
        if finished["state"] != "completed":
            raise AssertionError(f"{ctx.conversation} did not complete: {finished.get('problem')}")
        result = json.loads(finished["artifact"])
        if result["context"] != asdict(ctx) or result["grants"] != [asdict(g) for g in grants]:
            raise AssertionError(f"wrong context or grants in callback for {ctx.conversation}")
        return result

    async def change(rt, ctx, goal, value, previous):
        source = await turn(rt, ctx, goal)
        arguments = dict(
            source_task=source["task"],
            topic=TOPIC,
            key=KEY,
            value=value,
            expected_revision=previous,
            command_id=ctx.conversation,
        )
        revision = await rt.change_memory(ctx, **arguments)
        if revision != previous + 1:
            raise AssertionError(f"unexpected revision {revision} for {ctx.conversation}")
        changes[ctx.conversation] = {
            "source": source["task"],
            "conversation": ctx.conversation,
            "revision": revision,
            "value": value,
        }
        return arguments

    async def probe(rt, label, *, grant=RECALL, principal=owner, conversation=None, expected=None):
        ctx = replace(principal, conversation=conversation or label)
        result = await turn(rt, ctx, QUESTION, [grant] if grant else [])
        items = []
        job = None
        if expected is not None:
            row = changes[expected]
            items = [
                {
                    "kind": "memory",
                    "location": f"{TOPIC}/{KEY}",
                    "source": row["source"],
                    "conversation": row["conversation"],
                    "revision": row["revision"],
                    "text": row["value"],
                }
            ]
            job = JOBS[row["value"]]
        if result["items"] != items or result["recommended_job"] != job:
            raise AssertionError(f"incorrect model input or recommendation for {label}: {result}")
        reads[label] = result

    async with session("remember") as rt:
        original = await change(rt, owner, "请记住，远程岗位优先看亚洲时区。", "亚洲时区", 0)

    async with session("recall-asia-and-correct") as rt:
        await probe(rt, "asia-after-restart", expected="remember")
        await probe(rt, "no-grant", grant=None)
        await probe(rt, "other-topic", grant=Grant("memory.recall", "unrelated"))
        await probe(rt, "other-account", principal=foreign)
        try:
            await rt.change_memory(
                foreign,
                **{
                    **original,
                    "command_id": "foreign-change",
                    "expected_revision": 1,
                    "value": "外部篡改",
                },
            )
        except NotFound:
            denied = "not_found"
        else:
            raise AssertionError("another account could mutate the owner's source task")
        await change(rt, correction, "我改主意了，今后优先看欧洲时区的远程岗位。", "欧洲时区", 1)

    async with session("recall-europe-and-forget") as rt:
        await probe(rt, "europe-after-restart", expected="correct")
        await change(rt, forget, "请忘记我对远程岗位时区的偏好。", None, 2)

    async with session("recall-after-forgetting") as rt:
        # The original command retains its receipt. A new command needs the current revision.
        replay_revision = await rt.change_memory(owner, **original)
        try:
            await rt.change_memory(owner, **{**original, "command_id": "stale-new-command"})
        except Conflict:
            stale = "conflict"
        else:
            raise AssertionError("a stale command restored a forgotten preference")
        revision = await rt.memory_revision(owner, TOPIC, KEY)
        if (replay_revision, revision) != (1, 3):
            raise AssertionError("replaying the original change altered the tombstone revision")
        await probe(rt, "forgotten-after-restart")
        # This room still contains the original request. Its historical turns need a separate grant.
        await probe(rt, "original-room-without-history", conversation=owner.conversation)

    return {
        "backend": next(iter(database)),
        "native_runtime_starts": starts,
        "changes": changes,
        "model_callbacks": reads,
        "foreign_mutation": denied,
        "replay_receipt_revision": replay_revision,
        "stale_mutation": stale,
        "tombstone_revision": revision,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", choices=("sqlite", "postgres"), default="sqlite")
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="lunima-memory-") as directory:
        database = {"sqlite": Path(directory) / "memory.db"}
        if args.backend == "postgres":
            if not (dsn := os.getenv("LUNIMA_TEST_DATABASE_URL")):
                parser.error("--backend postgres requires a dedicated LUNIMA_TEST_DATABASE_URL")
            database = {"postgres": dsn}
        report = asyncio.run(evaluate_memory(database))
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"Memory lifecycle passed ({args.backend}): {args.report}")


if __name__ == "__main__":
    main()
