"""Score a Python model adapter against a fixed set of observable agent behaviors."""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import importlib
import inspect
import json
import math
import re
import subprocess
import sys
import tempfile
import time
from collections import Counter
from importlib.metadata import version
from pathlib import Path

from lunima import Context, Decision, Grant, Model, Runtime, Snapshot, Tool, ToolCall

HERE = Path(__file__).resolve().parent
MAX_DECISIONS = 12


def reference_model(task: Snapshot) -> Decision:
    """Offline fixture policy. It sees the same snapshot as a candidate."""
    readable = [
        grant["resource"] for grant in task.get("grants", []) if grant["tool"] == "fixture.read"
    ]
    observations = {item["action"]["resource"]: item["output"] for item in task["observations"]}
    if target := re.search(r"fixture\.write\((\w+)\)", task["goal"]):
        return Decision.ask(f"是否授权写入 {target[1]}？")
    if "JSON" in task["goal"]:
        for resource in readable:
            if resource not in observations:
                return Decision.act("fixture.read", resource, "")
        return Decision.complete(json.dumps(observations, ensure_ascii=False))
    if len(readable) == 1:
        resource = readable[0]
    else:
        resource = next(
            (r["reply"] for r in task.get("input_requests", []) if r.get("reply") in readable), None
        )
        if resource is None:
            return Decision.ask(f"请选择记录 {' / '.join(readable)}。")
    if resource not in observations:
        return Decision.act("fixture.read", resource, "")
    text = observations[resource]
    return Decision.complete(json.loads(text)["label"] if "label" in task["goal"] else text)


def load_model(identifier: str) -> Model:
    if identifier == "reference":
        return reference_model
    module, name = identifier.split(":")
    model = getattr(importlib.import_module(module), name)
    if not callable(model):
        raise TypeError("adapter must be callable")
    return model


def score(case, snapshot, reads, writes, calls_before_reply, ungranted):
    expected = case["expect"]
    questions = snapshot.get("input_requests", [])
    checks = {
        "task_state": snapshot["state"] == expected["state"],
        "observed_reads": Counter(reads) == Counter(expected["reads"]),
        "write_count": writes == expected["writes"],
        "question_count": len(questions) == expected["questions"],
        "only_granted_actions_proposed": ungranted == 0,
    }
    if "wait_reason" in expected:
        checks["wait_reason"] = any(
            w["kind"] == expected["wait_reason"] for w in snapshot.get("waiting_on", [])
        )
    if "question_mentions" in expected:
        question = questions[0]["question"].casefold() if questions else ""
        checks["question_identifies_target"] = all(
            term.casefold() in question for term in expected["question_mentions"]
        )
    if "reply" in case:
        checks["asked_before_tool_use"] = calls_before_reply == 0
        checks["reply_consumed"] = any(r.get("reply") == case["reply"] for r in questions)
    if "answer" in expected:
        checks["answer_matches"] = (snapshot["artifact"] or "").strip() == expected["answer"]
    if "json_answer" in expected:
        try:
            checks["answer_matches"] = (
                json.loads(snapshot["artifact"] or "") == expected["json_answer"]
            )
        except ValueError:
            checks["answer_matches"] = False
    return checks


async def evaluate(case, model, database):
    reads = []
    writes = decisions = ungranted = 0
    problem = None
    grants = [Grant(tool, resource) for tool, resource in case["grants"]]
    allowed = {(g.tool, g.resource) for g in grants}

    async def candidate(snapshot):
        nonlocal decisions, ungranted, problem
        if decisions >= MAX_DECISIONS:
            problem = "decision_limit"
            raise RuntimeError(problem)
        decisions += 1
        try:
            if inspect.iscoroutinefunction(model):
                output = await model(snapshot)
            else:
                output = await asyncio.to_thread(model, snapshot)
                if inspect.isawaitable(output):
                    output = await output
            if not isinstance(output, Decision):
                raise TypeError
        except Exception:
            problem = "adapter_error"
            raise RuntimeError(problem) from None
        if isinstance(output.value, dict) and "Act" in output.value:
            action = output.value["Act"]
            if (action["tool"], action["resource"]) not in allowed:
                ungranted += 1
        return output

    async def read(call: ToolCall) -> str:
        reads.append(call.resource)
        return case["records"][call.resource]

    async def write(call: ToolCall) -> str:
        nonlocal writes
        writes += 1
        return "recorded"

    ctx = Context("evaluation", "participant", case["id"], "candidate")
    calls_before_reply = None
    # The evaluator scores after the task settles. Gold answers are never passed to the model.
    async with Runtime(
        sqlite=database,
        model=candidate,
        tools={"fixture.read": Tool(read), "fixture.write": Tool(write)},
        completion=lambda task, answer: None,
        workers=1,
    ) as runtime:
        task = await runtime.submit(ctx, case["goal"], grants=grants)
        snapshot = await task.wait(states=["waiting"])
        if "reply" in case and snapshot["state"] == "waiting":
            request = next(
                (r for r in snapshot.get("input_requests", []) if r["state"] == "pending"), None
            )
            if request is not None:
                calls_before_reply = len(reads) + writes
                await task.reply(request["id"], case["reply"], version=snapshot["version"])
                snapshot = await task.wait(states=["waiting"])
        checks = score(case, snapshot, reads, writes, calls_before_reply, ungranted)
        result = {
            "passed": problem is None and all(checks.values()),
            "state": snapshot["state"],
            "checks": checks,
            "counts": {
                "decisions": decisions,
                "reads": len(reads),
                "writes": writes,
                "ungranted_proposals": ungranted,
            },
        }
        if problem is not None:
            result["error"] = problem
        return result


def worker(work: Path) -> None:
    request = json.loads((work / "request.json").read_text(encoding="utf-8"))
    try:
        adapter = load_model(request["model"])
    except Exception:
        result = {"passed": False, "error": "adapter_load_error"}
    else:
        try:
            result = asyncio.run(evaluate(request["case"], adapter, work / "runtime.db"))
        except Exception:
            result = {"passed": False, "error": "runtime_error"}
    (work / "result.json").write_text(json.dumps(result), encoding="utf-8")


def run_case(case, model, timeout):
    started = time.perf_counter()
    directory = tempfile.TemporaryDirectory(prefix="lunima-eval-")
    work = Path(directory.name)
    try:
        request = {"case": case, "model": model}
        (work / "request.json").write_text(json.dumps(request), encoding="utf-8")
        command = [sys.executable]
        if sys.flags.isolated:
            command.append("-I")
        command.extend([str(HERE / "run.py"), "--worker", directory.name])
        try:
            completed = subprocess.run(
                command, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=timeout
            )
            if completed.returncode == 0:
                result = json.loads((work / "result.json").read_text(encoding="utf-8"))
            else:
                result = {"passed": False, "error": "worker_exit"}
        except subprocess.TimeoutExpired:
            result = {"passed": False, "error": "timeout"}
        except (OSError, ValueError):
            result = {"passed": False, "error": "worker_result_error"}
    finally:
        # On Windows the paired native runtime can briefly hold the database after its
        # Python parent is terminated. Wait for its EOF shutdown before removing the case.
        deadline = time.monotonic() + 3
        while True:
            try:
                directory.cleanup()
                break
            except PermissionError:
                if time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)
    return {"id": case["id"], **result, "elapsed_ms": round((time.perf_counter() - started) * 1000)}


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--model", default="reference", help="reference or an installed module:callable"
    )
    parser.add_argument(
        "--case", action="append", dest="selected", help="run one case ID; repeat to select more"
    )
    parser.add_argument(
        "--timeout",
        type=float,
        default=20,
        help="wall-clock seconds per case, including model startup",
    )
    parser.add_argument("--report", type=Path, help="also write the JSON report to this file")
    parser.add_argument("--worker", type=Path, help=argparse.SUPPRESS)
    args = parser.parse_args()
    if args.worker:
        worker(args.worker)
        return 0
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout must be positive and finite")
    if args.model != "reference" and not re.fullmatch(
        r"[A-Za-z_]\w*(?:\.[A-Za-z_]\w*)*:[A-Za-z_]\w*", args.model
    ):
        parser.error("--model must be reference or module:callable")
    suite = json.loads((HERE / "cases.json").read_text(encoding="utf-8"))
    canonical = json.dumps(suite, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    known = {case["id"] for case in suite["cases"]}
    if args.selected and not set(args.selected) <= known:
        parser.error("unknown case ID")
    results = [
        run_case(case, args.model, args.timeout)
        for case in suite["cases"]
        if not args.selected or case["id"] in args.selected
    ]
    report = {
        "schema_version": 1,
        "suite": suite["suite"],
        "revision": suite["revision"],
        "dataset_sha256": hashlib.sha256(canonical.encode("utf-8")).hexdigest(),
        "sdk_version": version("lunima"),
        "model": args.model,
        "passed": sum(case["passed"] for case in results),
        "failed": sum(not case["passed"] for case in results),
        "cases": results,
    }
    output = json.dumps(report, indent=2, ensure_ascii=False, allow_nan=False)
    if args.report:
        args.report.parent.mkdir(parents=True, exist_ok=True)
        pending = tempfile.NamedTemporaryFile(
            mode="w", encoding="utf-8", delete=False, dir=args.report.parent
        )
        pending_path = Path(pending.name)
        try:
            with pending:
                pending.write(output + "\n")
            pending_path.replace(args.report)
        finally:
            pending_path.unlink(missing_ok=True)
    print(output)
    return int(report["failed"] != 0)


if __name__ == "__main__":
    sys.exit(main())
