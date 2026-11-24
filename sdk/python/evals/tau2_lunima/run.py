"""Compare the Lunima host against the official τ²-bench Airline text agent."""

# ruff: noqa: E402

from __future__ import annotations

import argparse
import hashlib
import json
import os
import random
import sqlite3
import sys
import time
from collections.abc import Iterator
from concurrent.futures import FIRST_COMPLETED, ThreadPoolExecutor, wait
from contextlib import closing
from dataclasses import dataclass
from importlib.metadata import version
from pathlib import Path
from threading import Event
from unittest.mock import patch
from uuid import uuid4

# Isolated Python excludes the script directory, so add just the evaluation package.
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
os.environ["LITELLM_LOCAL_MODEL_COST_MAP"] = "True"
os.environ["NO_PROXY"] = "127.0.0.1,::1"

from loguru import logger

logger.remove()
logger.add(sys.stderr, level="CRITICAL")

# The pinned upstream packages call load_dotenv on import. The broker provides
# all model transport configuration explicitly to this process.
with patch("dotenv.load_dotenv", return_value=False):
    import litellm
    from tau2.config import DEFAULT_MAX_ERRORS, DEFAULT_MAX_STEPS, DEFAULT_SEED
    from tau2.data_model.tasks import Task
    from tau2.evaluator.evaluator import EvaluationType, evaluate_simulation
    from tau2.orchestrator.orchestrator import Orchestrator
    from tau2.registry import registry
    from tau2.run import get_tasks, run_task
    from tau2.utils.utils import DATA_DIR

    from tau2_lunima.agent import LunimaAgent
    from tau2_lunima.ledger import Ledger, run_lock, unknown_429
    from tau2_lunima.prepare import REVISION
    from tau2_lunima.provider import (
        STOP_STATUSES,
        ProviderStopped,
        Usage,
        current_usage,
        install_transport,
    )
    from tau2_lunima.rate_limit import MAX_COOLDOWN_SECONDS
    from tau2_lunima.report import write_reports

DOMAIN = "airline"
USER = "user_simulator"
ARMS = ("upstream", "lunima")
DEFAULT_OUTPUT = Path("target/tau2-bench")
SOURCE_FINGERPRINTS = {
    "db.json": "1af9fea6e03ca7ca15a22bb3fcaf3e351393e3fc9070b6777947da8996f7531b",
    "policy.md": "10dc0525421521208be39cee235bba84a16e2bcba9899eb93d92cd81d2f62fc4",
    "tasks.json": "40d692b3fca780f46b56d48b447fd8db79a653f216667b8ed7c1a88380544532",
}
MODEL_ARGS = {"temperature": 0.0, "num_retries": 0, "max_retries": 0, "timeout": 180}


@dataclass(frozen=True)
class Case:
    arm: str
    task: Task
    trial: int
    seed: int

    @property
    def key(self) -> tuple[str, str, int]:
        return self.arm, self.task.id, self.trial

    @property
    def name(self) -> str:
        return f"{self.arm}-{self.task.id}-{self.trial}"

    def model_args(self, run_id: str, role: str, model_args: dict) -> dict:
        return {
            **model_args,
            "extra_headers": {
                "x-opencode-session": f"tau2-{run_id}-{self.name}-{role}",
                "X-Lunima-Eval-Simulation": self.name,
                "X-Lunima-Eval-Role": role,
            },
        }


def run_simulation(
    case: Case, model: str, model_args: dict, output: Path, run_id: str
) -> tuple[str, dict]:
    started = time.perf_counter()
    usage = Usage()
    usage_token = current_usage.set(usage)
    agent_args = case.model_args(run_id, "agent", model_args)
    user_args = case.model_args(run_id, "user", model_args)
    audit = None
    orchestrator = None
    simulation = None
    try:
        if case.arm == "upstream":
            simulation = run_task(
                DOMAIN,
                case.task,
                "llm_agent",
                USER,
                llm_agent=model,
                llm_args_agent=agent_args,
                llm_user=model,
                llm_args_user=user_args,
                max_steps=DEFAULT_MAX_STEPS,
                max_errors=DEFAULT_MAX_ERRORS,
                evaluation_type=EvaluationType.ALL,
                seed=case.seed,
            )
        else:
            environment = registry.get_env_constructor(DOMAIN)()
            user = registry.get_user_constructor(USER)(
                tools=environment.get_user_tools() if environment.user_tools else None,
                instructions=str(case.task.user_scenario),
                llm=model,
                llm_args=user_args,
            )
            sqlite_path = output / "runtime" / f"{case.name}.sqlite"
            with LunimaAgent(
                environment=environment, sqlite=sqlite_path, llm=model, llm_args=agent_args
            ) as agent:
                orchestrator = Orchestrator(
                    domain=DOMAIN,
                    agent=agent,
                    user=user,
                    environment=agent.environment,
                    task=case.task,
                    max_steps=DEFAULT_MAX_STEPS,
                    max_errors=DEFAULT_MAX_ERRORS,
                    seed=case.seed,
                    solo_mode=False,
                )
                try:
                    simulation = orchestrator.run()
                finally:
                    audit = agent.audit
            simulation.reward_info = evaluate_simulation(
                simulation, case.task, EvaluationType.ALL, False, DOMAIN
            )
        simulation.trial = case.trial
        status = "scored"
        outcome = {"simulation": simulation.model_dump(mode="json")}
    except Exception as error:
        http_status = getattr(error, "status_code", None)
        status = (
            "provider_stopped"
            if isinstance(error, ProviderStopped) or http_status in STOP_STATUSES
            else "failed"
        )
        message = str(error)
        if secret := os.environ.get("OPENAI_API_KEY"):
            message = message.replace(secret, "[redacted]")
        outcome = {
            "error_type": type(error).__name__,
            "error": message[:2000],
            "http_status": http_status,
        }
        if simulation is not None:
            simulation.trial = case.trial
            outcome["unscored_simulation"] = simulation.model_dump(mode="json")
            outcome["termination_reason"] = simulation.termination_reason.value
        elif orchestrator is not None:
            outcome["partial_trajectory"] = [
                message.model_dump(mode="json") for message in orchestrator.get_trajectory()
            ]
    finally:
        current_usage.reset(usage_token)
    outcome.update(
        audit=audit,
        elapsed_seconds=time.perf_counter() - started,
        provider_requests=dict(usage.requests),
        provider_status=dict(usage.status),
        provider_tokens=dict(usage.tokens),
    )
    return status, outcome


def plan_cases(tasks: list[Task], seeds: list[int]) -> Iterator[Case]:
    for trial, seed in enumerate(seeds):
        for index, task in enumerate(tasks):
            # Alternate which arm is admitted first for a matching pair.
            for arm in ARMS if (index + trial) % 2 == 0 else ARMS[::-1]:
                yield Case(arm, task, trial, seed)


def run_cases(
    cases: Iterator[Case],
    ledger: Ledger,
    model: str,
    model_args: dict,
    output: Path,
    concurrency: int,
    stopped: Event,
    run_id: str,
    fail_fast: bool = False,
) -> None:
    with ThreadPoolExecutor(max_workers=concurrency) as executor:
        active = {}
        exhausted = False
        pending = None
        while True:
            while not exhausted and not stopped.is_set() and len(active) < concurrency:
                if ledger.stop_reason():
                    stopped.set()
                    break
                pending = pending or next(cases, None)
                if pending is None:
                    exhausted = True
                elif ledger.claim(*pending.key, pending.seed):
                    future = executor.submit(
                        run_simulation, pending, model, model_args, output, run_id
                    )
                    active[future] = pending
                    print(f"Started {pending.name}", flush=True)
                elif ledger.stop_reason():
                    stopped.set()
                    break
                pending = None
            if not active:
                deadline = None if fail_fast else ledger.next_cooldown()
                if exhausted or deadline is None:
                    break
                time.sleep(max(0, min(MAX_COOLDOWN_SECONDS, deadline - time.time())))
                if not ledger.resume_cooldown(time.time()):
                    break
                stopped.clear()
                continue
            done, _ = wait(active, return_when=FIRST_COMPLETED)
            for future in done:
                case = active.pop(future)
                status, outcome = future.result()
                ledger.finish(*case.key, status, outcome)
                print(f"{case.name}: {status} ({outcome['elapsed_seconds']:.1f}s)", flush=True)


def run_canary(
    cases: Iterator[Case],
    ledger: Ledger,
    model: str,
    model_args: dict,
    output: Path,
    preflight_at: float,
) -> None:
    for case in cases:
        if ledger.claim_canary(*case.key, case.seed, preflight_at):
            print(f"Started unknown-429 canary {case.name}", flush=True)
            status, outcome = run_simulation(case, model, model_args, output, uuid4().hex[:12])
            ledger.finish(*case.key, status, outcome)
            print(f"{case.name}: {status} ({outcome['elapsed_seconds']:.1f}s)", flush=True)
            return
    raise ValueError("No unclaimed simulation positions remain for the canary")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--smoke", action="store_true", help="Run one scripted case in both arms")
    parser.add_argument("--model", default="openai/deepseek-v4.1-flash")
    parser.add_argument("--out", type=Path)
    parser.add_argument("--concurrency", type=int, choices=range(1, 5), default=4)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument(
        "--report-only", action="store_true", help="Read the ledger without model calls"
    )
    mode.add_argument(
        "--resume-broker",
        action="store_true",
        help="Continue unclaimed slots after a broker-unavailable HTTP 503 stop",
    )
    mode.add_argument(
        "--probe-unknown-429",
        action="store_true",
        help="Run one unclaimed simulation after the first-party broker verifies Go allowance",
    )
    mode.add_argument(
        "--resume-after-429-canary",
        action="store_true",
        help="Continue unclaimed positions after the current unknown 429's successful canary",
    )
    parser.add_argument(
        "--fail-fast",
        action="store_true",
        help="Stop at the first 429, including a short rate limit with an explicit Retry-After",
    )
    args = parser.parse_args()
    if not args.model.startswith("openai/"):
        parser.error("An openai/<model-id> routed by the local broker is required")
    if not sys.flags.utf8_mode:
        parser.error("Run Python with -X utf8 to load the upstream benchmark data")
    airline = DATA_DIR / "tau2" / "domains" / DOMAIN
    for name, expected in SOURCE_FINGERPRINTS.items():
        if hashlib.sha256((airline / name).read_bytes()).hexdigest() != expected:
            raise ValueError(f"Unexpected upstream Airline file: {name}")
    tasks = get_tasks(DOMAIN)
    if len(tasks) != 50 or len({task.id for task in tasks}) != 50:
        raise ValueError("Expected all 50 official Airline tasks at the pinned upstream revision")
    trials = 1 if args.smoke else 2
    if args.smoke:
        tasks = tasks[:1]
    seed_rng = random.Random(DEFAULT_SEED)
    seeds = [seed_rng.randint(0, 1000000) for _ in range(trials)]
    model_args = dict(MODEL_ARGS)
    if args.model == "openai/deepseek-v4.1-flash":
        # The official text history keeps content and calls. DeepSeek's thinking
        # mode needs earlier reasoning fields as well when tools are present.
        model_args["extra_body"] = {"thinking": {"type": "disabled"}}
    plan = {
        "schema": 1,
        "upstream": REVISION,
        "domain": DOMAIN,
        "task_ids": [task.id for task in tasks],
        "dataset_sha256": SOURCE_FINGERPRINTS,
        "arms": list(ARMS),
        "seeds": seeds,
        "seed": DEFAULT_SEED,
        "model": args.model,
        "model_args": model_args,
        "simulator": USER,
        "evaluation": EvaluationType.ALL.value,
        "max_steps": DEFAULT_MAX_STEPS,
        "max_errors": DEFAULT_MAX_ERRORS,
        "smoke": args.smoke,
        "versions": {name: version(name) for name in ("tau2", "litellm", "lunima")},
    }
    output = args.out or DEFAULT_OUTPUT / ("smoke" if args.smoke else "hosted")
    quota_override = args.probe_unknown_429 or args.resume_after_429_canary
    if (args.report_only or args.resume_broker or quota_override) and not (
        output / "ledger.sqlite"
    ).is_file():
        parser.error("The requested run ledger does not exist")
    if quota_override:
        try:
            preflight_at = float(os.environ.get("LUNIMA_TAU2_PROBE_PREFLIGHT_AT", ""))
        except ValueError:
            parser.error("Start the canary through the first-party broker's allowance preflight")
        if args.smoke or not 0 <= time.time() - preflight_at <= 120:
            parser.error("The requested continuation requires a fresh Go preflight")
        if args.probe_unknown_429 and args.concurrency != 1:
            parser.error("The canary requires concurrency 1")
    output.mkdir(parents=True, exist_ok=True)
    (output / "runtime").mkdir(exist_ok=True)
    ledger_path = output / "ledger.sqlite"
    litellm.telemetry = False
    litellm.success_callback = []
    litellm.failure_callback = []
    stopped = Event()
    with run_lock(output), closing(sqlite3.connect(ledger_path, timeout=30)) as connection:
        ledger = Ledger(connection, plan)
        if args.probe_unknown_429:
            stop = ledger.stop_reason()
            previous = ledger.canary()
            if not unknown_429(stop) or (previous and previous["previous_stop"] == stop):
                parser.error("This ledger does not permit a new unknown-429 canary")
            ledger.recover()
            install_transport(stopped, ledger_path, smoke=False, model=args.model, probe_stop=stop)
            try:
                run_canary(
                    plan_cases(tasks, seeds), ledger, args.model, model_args, output, preflight_at
                )
            finally:
                ledger.recover()
                summary = write_reports(output, ledger, plan, tasks)
        elif not args.report_only:
            ledger.recover()
            if args.resume_broker:
                install_transport(stopped, ledger_path, smoke=args.smoke, model=args.model)
                ledger.resume_broker()
            elif args.resume_after_429_canary:
                install_transport(stopped, ledger_path, smoke=False, model=args.model)
                ledger.resume_verified_canary(preflight_at)
            elif not ledger.stop_reason() or (
                not args.fail_fast and ledger.next_cooldown() is not None
            ):
                install_transport(stopped, ledger_path, smoke=args.smoke, model=args.model)
            if not ledger.stop_reason() or (
                not args.fail_fast and ledger.next_cooldown() is not None
            ):
                try:
                    run_cases(
                        plan_cases(tasks, seeds),
                        ledger,
                        args.model,
                        model_args,
                        output,
                        args.concurrency,
                        stopped,
                        uuid4().hex[:12],
                        args.fail_fast,
                    )
                finally:
                    ledger.recover()
                    summary = write_reports(output, ledger, plan, tasks)
            else:
                summary = write_reports(output, ledger, plan, tasks)
        else:
            summary = write_reports(output, ledger, plan, tasks)
    print(json.dumps(summary["coverage"], ensure_ascii=False), flush=True)
    if args.report_only:
        return 0
    if args.probe_unknown_429:
        return 0 if summary["quota_canary"]["status"] == "scored" else 1
    return 0 if summary["coverage"]["scored"] == summary["coverage"]["planned"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
