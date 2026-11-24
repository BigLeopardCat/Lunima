"""Exercise an embedded runtime against a gated HTTP model and a bounded rate-limit policy."""

import argparse
import asyncio
import json
import os
import tempfile
import threading
import time
from collections import Counter
from contextlib import closing, contextmanager
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.metadata import version
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, ModelRateLimited, Runtime, Tool

RECORD = Grant("record", "fixture")
SLOW = ("cancel", "steer")
COOLDOWN = ("cooldown", "still-limited")
RETRY_SECONDS = 5
HOLD_SECONDS = 1


def check(condition, message):
    if not condition:
        raise AssertionError(message)


def ms_since(start):
    return round((time.perf_counter() - start) * 1000, 3)


class Provider:
    def __init__(self):
        self.started = time.perf_counter()
        self.entered = {name: threading.Event() for name in SLOW}
        self.release = {name: threading.Event() for name in SLOW}
        self.lock = threading.Lock()
        self.requests = []
        self.attempts = Counter()
        self.inflight = self.peak = 0

    def reply(self, goal, task, version):
        with self.lock:
            self.inflight += 1
            self.peak = max(self.peak, self.inflight)
            self.attempts[goal] += 1
            attempt = self.attempts[goal]
            started = ms_since(self.started)
        if goal in SLOW:
            self.entered[goal].set()
            if not self.release[goal].wait(30):
                status = 504
            else:
                status = 200 if goal == "cancel" else 429
        elif goal in ("limited", "still-limited") or (goal == "cooldown" and attempt == 1):
            status = 429
        else:
            status = 200
        with self.lock:
            self.inflight -= 1
            self.requests.append(
                {
                    "case": goal,
                    "task": task,
                    "version": version,
                    "attempt": attempt,
                    "status": status,
                    "start_ms": started,
                    "end_ms": ms_since(self.started),
                }
            )
        return status

    @contextmanager
    def serve(self):
        class Handler(BaseHTTPRequestHandler):
            def do_POST(handler):
                goal = handler.path.removeprefix("/model/")
                status = self.reply(
                    goal,
                    handler.headers["X-Fixture-Task"],
                    int(handler.headers["X-Fixture-Version"]),
                )
                handler.send_response(status)
                if status == 429:
                    handler.send_header("Retry-After", str(RETRY_SECONDS))
                data = goal.encode() if status == 200 else b""
                handler.send_header("Content-Length", str(len(data)))
                handler.end_headers()
                handler.wfile.write(data)

            def log_message(handler, *args):
                pass

        with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
            self.port = server.server_port
            thread = threading.Thread(target=server.serve_forever, kwargs={"poll_interval": 0.05})
            thread.start()
            try:
                yield
            finally:
                for event in self.release.values():
                    event.set()
                server.shutdown()
                thread.join()

    def request(self, goal, task, version):
        with closing(HTTPConnection("127.0.0.1", self.port, timeout=35)) as connection:
            connection.request(
                "POST",
                f"/model/{goal}",
                headers={"X-Fixture-Task": task, "X-Fixture-Version": str(version)},
            )
            response = connection.getresponse()
            return response.status, response.getheader("Retry-After"), response.read().decode()


class Host:
    def __init__(self, database, provider):
        self.tenant = str(uuid4())
        self.database = database
        self.provider = provider
        self.effects = []

    def context(self, name):
        return Context(self.tenant, f"user-{name}", f"chat-{name}", "worker")

    async def model(self, view):
        if view["observations"]:
            return Decision.complete(view["observations"][-1]["output"])
        goal = view["goal"]
        status, retry_after, content = await asyncio.to_thread(
            self.provider.request, goal, view["id"], view["version"]
        )
        if status == 429:
            # Only this fixture's read-only planning request opts into one retry. The stored
            # timer survives a host restart and prevents a second cooldown for the same version.
            if goal in COOLDOWN and not view.get("timers"):
                check(retry_after == str(RETRY_SECONDS), "fixture omitted its retry delay")
                due_ms = time.time_ns() // 1_000_000 + int(retry_after) * 1000
                return Decision.wait_until("provider-retry", due_ms)
            raise ModelRateLimited("fixture rejected the request")
        check(status == 200 and content == goal, f"unexpected fixture response for {goal}")
        return Decision.act(RECORD.tool, RECORD.resource, content)

    async def execute(self, call):
        check(call.context == self.context(call.input.removesuffix("-v2")), "misrouted tool")
        self.effects.append((call.task, call.version, call.operation))
        return call.input

    def runtime(self, workers):
        return Runtime(
            **self.database,
            model=self.model,
            tools={RECORD.tool: Tool(self.execute)},
            workers=workers,
        )

    async def submit(self, rt, name):
        return await rt.submit(self.context(name), name, grants=[RECORD])


async def acknowledge(command, origin):
    start = time.perf_counter()
    receipt = await command
    return receipt, {"start_ms": round((start - origin) * 1000, 3), "ack_ms": ms_since(start)}


async def control_workload(host):
    p = host.provider
    async with host.runtime(2) as rt:
        cancelled, revised = await asyncio.gather(*(host.submit(rt, name) for name in SLOW))
        try:
            entered = await asyncio.gather(
                *(asyncio.to_thread(p.entered[n].wait, 15) for n in SLOW)
            )
            check(all(entered), "both model requests must reach the HTTP server")
            sibling = await host.submit(rt, "sibling")
            gauges = await rt.metrics()
            check((gauges["model_slots"], gauges["queued"]) == (2, 1), "backlog not observed")
            check(
                (await sibling.timing())["worker_started_at_ms"] is None, "sibling bypassed queue"
            )
            # Give the queued sibling a known period behind the two open HTTP requests.
            await asyncio.sleep(HOLD_SECONDS)
            (cancellation, cancel_timing), (revision, steer_timing) = await asyncio.gather(
                acknowledge(cancelled.cancel(version=1), p.started),
                acknowledge(revised.steer("steer-v2", replace=True, version=1), p.started),
            )
            check(
                cancellation["state"] == "cancelled" and revision["version"] == 2,
                "control acknowledgment failed",
            )
            check(not p.requests, "a held response escaped before control acknowledgments")
            p.release["cancel"].set()
            check((await sibling.wait(timeout=15))["artifact"] == "sibling", "sibling failed")
            sibling_completed_ms = ms_since(p.started)
            # The stale 429 follows a successful sibling delivery, even on a slow machine.
        finally:
            for gate in p.release.values():
                gate.set()
        final = await revised.wait(timeout=15)
        check((final["version"], final["artifact"]) == (2, "steer-v2"), "new goal was lost")
        # A terminal task can become visible before the old callback's timing is committed.
        async with asyncio.timeout(15):
            while (await revised.timing(version=1))["model_finished_at_ms"] is None:
                await asyncio.sleep(0.01)
        rows = {
            "cancel_v1": {"task": cancelled.id, **await cancelled.timing(version=1)},
            "steer_v1": {"task": revised.id, **await revised.timing(version=1)},
            "steer_v2": {"task": revised.id, **await revised.timing()},
            "sibling": {"task": sibling.id, **await sibling.timing()},
        }
        for case, outcome in (("cancel_v1", "returned"), ("steer_v1", "rate_limited")):
            check(
                rows[case]["model_outcome"] == outcome and rows[case]["dispatched_at_ms"] is None,
                f"unexpected late callback for {case}: {rows[case]}",
            )
        check(
            (await cancelled.snapshot())["state"] == "cancelled", "late return revived cancellation"
        )
        check(
            Counter((task, v) for task, v, _ in host.effects)
            == {(sibling.id, 1): 1, (revised.id, 2): 1},
            "stale or duplicate tool effects after controls",
        )
        return {
            "cancel": cancel_timing,
            "steer": steer_timing,
            "sibling_completed_ms": sibling_completed_ms,
            "saturated": gauges,
            "first_dispatch_timing": rows,
            "tool_calls": len(host.effects),
        }


async def cooldown_workload(host):
    async with host.runtime(1) as rt:
        limited = await host.submit(rt, "limited")
        check((await limited.wait(timeout=10))["state"] == "failed", "429 must reach caller")
        rejected = {"task": limited.id, **await limited.timing()}
        check(
            rejected["model_outcome"] == "rate_limited" and rejected["dispatched_at_ms"] is None,
            f"unhandled 429 should be identifiable in timing: {rejected}",
        )
        tasks = [await host.submit(rt, name) for name in COOLDOWN]
        held = [await task.wait(states=["waiting"], timeout=10) for task in tasks]
        deadlines = []
        for snap in held:
            (timer,) = snap["waiting_on"]
            check(
                timer["kind"] == "timer" and timer["key"] == "provider-retry", "no durable cooldown"
            )
            deadlines.append(timer["due_at_ms"])
        other = await host.submit(rt, "other")
        check(
            (await other.wait(timeout=10))["artifact"] == "other", "cooldown occupied the only slot"
        )
        sibling_timing = {"task": other.id, **await other.timing()}
        check(
            all(host.provider.attempts[name] == 1 for name in COOLDOWN),
            "retry fired before shutdown",
        )
    check(
        time.time_ns() // 1_000_000 < min(deadlines),
        "host must shut down before the first deadline",
    )
    await asyncio.sleep(max(0, (max(deadlines) + 10) / 1000 - time.time()))

    rows = {}
    async with host.runtime(1) as rt:
        for name, original, due_ms in zip(COOLDOWN, tasks, deadlines, strict=True):
            task = rt.task(host.context(name), original.id)
            snap = await task.wait(timeout=15)
            trace = await task.trace()
            counts = Counter(e["kind"] for e in trace)
            check(
                snap["version"] == 1 and snap["timers"][0]["elapsed_at_ms"] >= due_ms, "early retry"
            )
            check(counts["timer_scheduled"] == counts["timer_elapsed"] == 1, "repeated cooldown")
            calls = [op for task_id, v, op in host.effects if task_id == task.id and v == 1]
            expected = 1 if name == "cooldown" else 0
            check(
                len(calls) == counts["dispatched"] == counts["observed"] == expected,
                "retry side effect mismatch",
            )
            check(
                (snap["state"], snap["artifact"])
                == (("completed", name) if expected else ("failed", None)),
                "retry did not respect its budget",
            )
            first, second = (r for r in host.provider.requests if r["case"] == name)
            check(
                second["start_ms"] - first["end_ms"] >= RETRY_SECONDS * 1000,
                "second upstream request preceded Retry-After",
            )
            timing = await task.timing()
            check(timing["model_outcome"] == "returned", "first callback returned a wait decision")
            rows[name] = {
                "task": task.id,
                "version": snap["version"],
                "state": snap["state"],
                "durable_timer": snap["timers"][0],
                "operations": calls,
                "timing": timing,
            }
    return {"unhandled_429": rejected, "sibling": sibling_timing, "after_restart": rows}


async def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--backend", choices=("sqlite", "postgres"), default="sqlite")
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    dsn = os.getenv("LUNIMA_TEST_DATABASE_URL")
    if args.backend == "postgres" and not dsn:
        parser.error("--backend postgres requires a dedicated LUNIMA_TEST_DATABASE_URL")
    provider = Provider()
    with tempfile.TemporaryDirectory(prefix="lunima-model-pressure-") as tmp, provider.serve():
        db = {"postgres": dsn} if args.backend == "postgres" else {"sqlite": Path(tmp) / "tasks.db"}
        host = Host(db, provider)
        async with asyncio.timeout(90):
            controls = await control_workload(host)
            cooldown = await cooldown_workload(host)
    expected = Counter({name: 1 for name in (*SLOW, "sibling", "steer-v2", "limited", "other")})
    expected.update({name: 2 for name in COOLDOWN})
    check(provider.attempts == expected and provider.peak == 2, "unexpected upstream call counts")
    check(
        len({op for _, _, op in host.effects}) == len(host.effects) == 4, "unexpected tool effects"
    )
    report = {
        "model": "loopback HTTP fixture",
        "sdk": version("lunima"),
        "backend": args.backend,
        "held_ms": HOLD_SECONDS * 1000,
        "retry_after_seconds": RETRY_SECONDS,
        "peak_http": provider.peak,
        "requests": sorted(provider.requests, key=lambda r: r["start_ms"]),
        "controls": controls,
        "cooldown": cooldown,
    }
    encoded = json.dumps(report, indent=2) + "\n"
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        args.report.write_text(encoded, encoding="utf-8")
        print(f"Model pressure checks passed ({args.backend}): {args.report}")
    else:
        print(encoded, end="")


if __name__ == "__main__":
    asyncio.run(main())
