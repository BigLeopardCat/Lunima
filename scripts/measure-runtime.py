"""Measure one installed Lunima runtime under sustained load and across a host crash."""

import argparse
import asyncio
import json
import math
import os
import sys
import tempfile
from collections import Counter
from dataclasses import asdict, dataclass, field
from importlib.metadata import version
from pathlib import Path
from time import perf_counter
from uuid import uuid4

from lunima import Context, Decision, Grant, LunimaError, Reconciliation, Runtime, Tool

READ = Grant("record.read", "records")
WRITE = Grant("record.write", "records")
SHORT_MS, LONG_MS = 10, 120
CRASH_EXIT = 73


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def elapsed_ms(start):
    return (perf_counter() - start) * 1000


def distribution(samples):
    ordered = sorted(samples)
    return {
        "count": len(ordered),
        **{
            label: round(ordered[math.ceil(len(ordered) * fraction) - 1], 2)
            for label, fraction in (("p50", 0.5), ("p95", 0.95), ("max", 1))
        },
    }


def decide(task, grant):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act(grant.tool, grant.resource, task["goal"])


@dataclass
class Case:
    context: Context
    kind: str
    entered: asyncio.Event = field(default_factory=asyncio.Event)
    release: asyncio.Event = field(default_factory=asyncio.Event)
    operations: dict[int, str] = field(default_factory=dict)
    acknowledged: float = 0
    first_model: float | None = None


async def run_case(runtime, case, saturated, controls):
    goal = case.context.conversation
    task = await runtime.submit(case.context, goal, grants=[READ])
    case.acknowledged = perf_counter()
    if case.kind in controls:
        await case.entered.wait()
        await saturated.wait()
        start = perf_counter()
        try:
            if case.kind == "cancel":
                reply = await task.cancel(version=1)
                check(reply["state"] == "cancelled", "cancel did not take effect")
            else:
                goal += "-revised"
                reply = await task.steer(goal, replace=True, version=1)
                check(
                    reply["version"] == 2 and reply["steering"]["in_flight"] == 1,
                    "lost in-flight revision",
                )
            controls[case.kind].append(elapsed_ms(start))
        finally:
            case.release.set()
    final = await task.wait()
    expected = (
        ("cancelled", 1, None)
        if case.kind == "cancel"
        else ("completed", 2 if case.kind == "revise" else 1, f"{case.context.subject}/{goal}")
    )
    check(
        (final["state"], final["version"], final["artifact"]) == expected,
        f"unexpected delivery for {goal}",
    )
    return task


async def audit_receipts(case, task):
    expected_versions = {1, 2} if case.kind == "revise" else {1}
    check(case.operations.keys() == expected_versions, "missing execution or stale replay")
    actual = Counter((v, op) for v, op in case.operations.items())
    # A cancellation receipt can reach its caller before the in-flight tool returns.
    while True:
        trace = await task.trace()
        observed = [e for e in trace if e["kind"] == "observed"]
        if len(observed) >= len(actual):
            break
        await asyncio.sleep(0.01)
    dispatch = [e for e in trace if e["kind"] == "dispatched"]
    for events in (dispatch, observed):
        check(
            Counter((e["version"], e["operation"]) for e in events) == actual,
            "receipt or dispatch mismatch",
        )
    if case.kind in ("cancel", "revise"):
        control_kind = "cancelled" if case.kind == "cancel" else "steered"
        control_seq = next(e["sequence"] for e in trace if e["kind"] == control_kind)
        old_receipt = next(e for e in observed if e["version"] == 1)
        check(
            old_receipt["sequence"] > control_seq, "original receipt was not recorded after control"
        )
    accepted = next(e for e in trace if e["kind"] == "accepted")
    timing = await task.timing(version=1)
    check(timing["model_outcome"] == "returned", "first model callback did not return")
    check(
        timing["admitted_at_ms"] == accepted["occurred_at_ms"]
        and timing["dispatched_at_ms"] == dispatch[0]["occurred_at_ms"],
        "first-dispatch timing disagrees with the committed trace",
    )
    return {
        "accept_to_first_dispatch_ms": timing["dispatched_at_ms"] - timing["admitted_at_ms"],
        "admission_to_model_ms": timing["model_started_at_ms"] - timing["admitted_at_ms"],
        "admission_to_worker_ms": timing["worker_started_at_ms"] - timing["admitted_at_ms"],
        "worker_to_model_ms": timing["model_started_at_ms"] - timing["worker_started_at_ms"],
        "first_model_elapsed_ms": timing["model_elapsed_ms"],
        "model_return_to_dispatch_ms": timing["dispatched_at_ms"] - timing["model_finished_at_ms"],
        "dispatch_to_receipt_ms": timing["observed_at_ms"] - timing["dispatched_at_ms"],
    }


async def mixed_load(database, workers, window, count):
    tenant = str(uuid4())
    kinds = ("cancel", "revise", "long", "short", "short", "long", "short", "short")
    cases = {
        f"chat-{i}": Case(
            Context(tenant, f"user-{i % 7}", f"chat-{i}", f"agent-{i % 3}"), kinds[i % len(kinds)]
        )
        for i in range(count)
    }
    saturated = asyncio.Event()
    active = peak = 0
    controls = {"cancel": [], "revise": []}

    async def model(view):
        case = cases[view["context"]["conversation"]]
        check(view["context"] == asdict(case.context), "model received a foreign context")
        if case.first_model is None:
            case.first_model = perf_counter()
        return decide(view, READ)

    async def read(call):
        nonlocal active, peak
        case = cases[call.context.conversation]
        check(call.context == case.context, "tool received a foreign context")
        check(call.version not in case.operations, "duplicate tool execution for a goal version")
        case.operations[call.version] = call.operation
        active += 1
        peak = max(peak, active)
        try:
            check(active <= workers, "tool concurrency exceeded the worker limit")
            if active == workers:
                saturated.set()
            case.entered.set()
            await saturated.wait()
            if call.version == 1 and case.kind in controls:
                await case.release.wait()
            else:
                await asyncio.sleep((LONG_MS if case.kind == "long" else SHORT_MS) / 1000)
            return f"{call.context.subject}/{call.input}"
        finally:
            active -= 1

    pending = iter(cases.values())
    finished = []
    async with Runtime(
        **database,
        workers=workers,
        model=model,
        tools={READ.tool: Tool(read, overlap_revisions=True)},
    ) as runtime:

        async def client():
            for case in pending:
                task = await run_case(runtime, case, saturated, controls)
                finished.append((case, task))

        start = perf_counter()
        async with asyncio.TaskGroup() as group:
            for _ in range(window):
                group.create_task(client())
        duration = elapsed_ms(start)
        stages = {}
        after_ack = []
        before_ack = 0
        operations = set()
        for case, task in finished:
            for name, value in (await audit_receipts(case, task)).items():
                stages.setdefault(name, []).append(value)
            operations.update(case.operations.values())
            lag = (case.first_model - case.acknowledged) * 1000
            after_ack.append(max(0, lag))
            before_ack += lag < 0
        check(peak == workers and active == 0, "worker slots did not fill and drain")
        check(len({task.id for _, task in finished}) == count, "duplicate task ID")
        check(
            len(operations) == count + len(controls["revise"]),
            "operation ID reused across executions",
        )
        metrics = await runtime.metrics()
        check(metrics["tool_calls"] == len(operations), "runtime tool counter disagrees with host")
    return {
        "window": window,
        "tasks": count,
        "elapsed_ms": round(duration, 2),
        "peak_tools": peak,
        "completed": count - len(controls["cancel"]),
        "cancelled": len(controls["cancel"]),
        "revised": len(controls["revise"]),
        "tool_calls": len(operations),
        **{name: distribution(samples) for name, samples in stages.items()},
        "runtime_metrics": metrics,
        "submit_ack_to_first_model_ms": distribution(after_ack),
        "model_before_ack": before_ack,
        "cancel_ack_ms": distribution(controls["cancel"]),
        "revise_ack_ms": distribution(controls["revise"]),
    }


def effect(directory, call):
    return directory / f"{call.operation}.json", {
        "task": call.task,
        "version": call.version,
        "value": f"{call.context.conversation}/{call.input}",
    }


def write_effect(directory, call):
    path, record = effect(directory, call)
    with path.open("x", encoding="utf-8") as destination:
        json.dump(record, destination)
    return record["value"]


async def prepare_crash(database, directory, workers):
    tenant = str(uuid4())
    full = asyncio.Event()
    writes = 0
    tasks = {}

    async def pending_write(call):
        nonlocal writes
        write_effect(directory, call)
        writes += 1
        if writes == workers:
            full.set()
        await asyncio.Event().wait()

    async with Runtime(
        **database,
        workers=workers,
        model=lambda t: decide(t, WRITE),
        tools={WRITE.tool: Tool(pending_write)},
    ) as runtime:

        async def submit(name, *, hold=False):
            ctx = Context(tenant, "owner", name, "writer")
            task = await runtime.submit(
                ctx, name, grants=[WRITE], pause_before=WRITE.tool if hold else None
            )
            tasks[name] = task.id
            return task

        held = await submit("held", hold=True)
        check(
            (await held.wait(states=["waiting"]))["waiting_on"][0]["kind"] == "before_dispatch",
            "checkpoint not held",
        )
        await asyncio.gather(*(submit(f"active-{i}") for i in range(workers)))
        await full.wait()
        await asyncio.gather(*(submit(f"queued-{i}") for i in range(workers)))
        cancelled = await submit("cancelled")
        revised = await submit("revised")
        await cancelled.cancel(version=1)
        await revised.steer("new", version=1, replace=True)
        check(writes == workers, "a queued write ran before the crash")
        (directory.parent / "manifest.json").write_text(
            json.dumps({"tenant": tenant, "tasks": tasks}), encoding="utf-8"
        )
        # Only this disposable Python host exits. Its native scheduler loses its stdin
        # with every worker still waiting for a receipt from an already-applied write.
        os._exit(CRASH_EXIT)


async def restart(database, backend, root, workers):
    directory = root / "effects"
    directory.mkdir()
    child = await asyncio.create_subprocess_exec(
        sys.executable,
        "-I",
        __file__,
        "--prepare-crash",
        str(root),
        "--backend",
        backend,
        "--workers",
        str(workers),
    )
    try:
        code = await child.wait()
    finally:
        if child.returncode is None:
            child.kill()
            await child.wait()
    check(code == CRASH_EXIT, f"crash fixture exited with code {code}")
    start = perf_counter()
    manifest = json.loads((root / "manifest.json").read_text(encoding="utf-8"))
    original = {p.stem: json.loads(p.read_text(encoding="utf-8")) for p in directory.glob("*.json")}
    check(len(original) == workers, "wrong number of external effects at crash")
    reconciled = Counter()

    async def reconcile(call):
        _, expected = effect(directory, call)
        check(
            original.get(call.operation) == expected,
            "reconciliation changed the operation or its owner",
        )
        reconciled[call.operation] += 1
        return Reconciliation.applied(expected["value"])

    runtime = Runtime(
        **database,
        workers=workers,
        model=lambda t: decide(t, WRITE),
        tools={WRITE.tool: Tool(lambda c: write_effect(directory, c), reconcile=reconcile)},
    )
    # Process exit and release of a native database lock can be observed in either order.
    while True:
        try:
            await runtime.__aenter__()
            break
        except LunimaError as error:
            if "database already has a scheduler" not in str(error) or elapsed_ms(start) >= 10000:
                raise
            await asyncio.sleep(0.025)
    try:
        ready_ms = elapsed_ms(start)
        tasks = {
            key: runtime.task(Context(manifest["tenant"], "owner", key, "writer"), task)
            for key, task in manifest["tasks"].items()
        }
        held = tasks.pop("held")

        async def verify(name, task):
            snapshot = await task.wait()
            expected = (
                ("cancelled", 1, None)
                if name == "cancelled"
                else (
                    "completed",
                    2 if name == "revised" else 1,
                    f"{name}/{'new' if name == 'revised' else name}",
                )
            )
            check(
                (snapshot["state"], snapshot["version"], snapshot["artifact"]) == expected,
                f"incorrect recovery for {name}",
            )

        await asyncio.gather(*(verify(name, task) for name, task in tasks.items()))
        drained_ms = elapsed_ms(start)
        check(
            reconciled == Counter(original.keys()),
            "original writes were not reconciled exactly once",
        )
        check(
            (await held.snapshot())["waiting_on"][0]["kind"] == "before_dispatch",
            "checkpoint released on restart",
        )
        release_start = perf_counter()
        await held.release(version=1, command_id="release")
        await verify("held", held)
        release_ms = elapsed_ms(release_start)
        records = [
            json.loads(path.read_text(encoding="utf-8"))["task"]
            for path in directory.glob("*.json")
        ]
        expected_ids = [task for name, task in manifest["tasks"].items() if name != "cancelled"]
        check(
            Counter(records) == Counter(expected_ids),
            "external write duplicated, omitted, or attributed to the wrong task",
        )
        return {
            "in_flight_at_exit": workers,
            "queued_at_exit": workers + 1,
            "reconciled": len(reconciled),
            "external_writes": len(records),
            "runtime_ready_ms": round(ready_ms, 2),
            "backlog_drained_ms": round(drained_ms, 2),
            "checkpoint_release_ms": round(release_ms, 2),
        }
    finally:
        await runtime.close()


async def exercise(args, root):
    database = test_database(args.backend, root)
    profiles = []
    for window in args.windows:
        profiles.append(await mixed_load(database, args.workers, window, args.tasks))
        print(
            f"Verified {args.tasks} {args.backend} tasks with {args.workers} workers and a window of {window}.",
            file=sys.stderr,
            flush=True,
        )
    recovery = await restart(database, args.backend, root, args.workers)
    return {
        "schema_version": 1,
        "sdk_version": version("lunima"),
        "backend": args.backend,
        "workers": args.workers,
        "tool_delay_ms": {"short": SHORT_MS, "long": LONG_MS},
        "profiles": profiles,
        "recovery": recovery,
    }


def test_database(backend, root):
    if backend == "postgres":
        return {"postgres": os.environ["LUNIMA_TEST_DATABASE_URL"]}
    return {"sqlite": root / "runtime.db"}


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", choices=("sqlite", "postgres"), default="sqlite")
    parser.add_argument("--workers", type=int, default=4)
    parser.add_argument(
        "--windows", nargs="+", type=int, help="maximum concurrent submitters in each profile"
    )
    parser.add_argument("--tasks", type=int, default=96, help="tasks per profile")
    parser.add_argument(
        "--timeout", type=float, default=600, help="overall liveness timeout in seconds"
    )
    parser.add_argument("--report", type=Path, help="also write the verified result as JSON")
    parser.add_argument("--prepare-crash", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if not 1 <= args.workers <= 256:
        parser.error("--workers must be between 1 and 256")
    if args.timeout <= 0:
        parser.error("--timeout must be positive")
    if args.backend == "postgres" and not os.getenv("LUNIMA_TEST_DATABASE_URL"):
        parser.error("--backend postgres requires a dedicated LUNIMA_TEST_DATABASE_URL")
    async with asyncio.timeout(args.timeout):
        if args.prepare_crash:
            await prepare_crash(
                test_database(args.backend, args.prepare_crash),
                args.prepare_crash / "effects",
                args.workers,
            )
            raise AssertionError("crash fixture returned normally")
        if args.tasks < max(8, args.workers):
            parser.error("use at least eight tasks and enough tasks to fill every worker")
        args.windows = args.windows or sorted({args.workers, min(args.tasks, args.workers * 4)})
        if any(not args.workers <= window <= args.tasks for window in args.windows):
            parser.error("each window must be between the worker count and the task count")
        with tempfile.TemporaryDirectory(prefix="lunima-load-") as workspace:
            report = await exercise(args, Path(workspace))
    encoded = json.dumps(report, indent=2) + "\n"
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(encoded, encoding="utf-8")
    print(encoded, end="")


if __name__ == "__main__":
    asyncio.run(main())
