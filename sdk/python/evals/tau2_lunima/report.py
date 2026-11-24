"""Write official-format trajectories and a coverage-aware matched comparison."""

from __future__ import annotations

import json
import math
import statistics
from collections import Counter, defaultdict
from pathlib import Path

from tau2.data_model.simulation import Results, SimulationRun
from tau2.data_model.tasks import Task
from tau2.metrics.agent_metrics import compute_metrics, is_successful, pass_hat_k
from tau2.run import get_info

from tau2_lunima.ledger import Ledger


def write_json(path: Path, value: dict) -> None:
    staged = path.with_suffix(".tmp")
    staged.write_text(json.dumps(value, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")
    staged.replace(path)


def add_counters(records: list[dict], key: str) -> dict:
    total = Counter()
    for item in records:
        total.update(item.get(key, {}))
    return dict(total)


def round_timings(values: list[float]) -> dict | None:
    if not values:
        return None
    ordered = sorted(values)
    return {
        "sum": round(sum(ordered), 3),
        "median": round(statistics.median(ordered), 3),
        "p95": round(ordered[math.ceil(len(ordered) * 0.95) - 1], 3),
        "max": round(ordered[-1], 3),
    }


def summarize_arm(records: list[dict], results: Results, expected: int, *, smoke: bool) -> dict:
    simulations = results.simulations
    reward_failures = Counter()
    for sim in simulations:
        if is_successful(sim.reward_info.reward):
            continue
        failed = [
            name.value
            for name, reward in (sim.reward_info.reward_breakdown or {}).items()
            if not is_successful(reward)
        ]
        reward_failures.update(failed or [sim.termination_reason.value])
    official = None
    if len(simulations) == expected and not smoke:
        official = compute_metrics(results).as_dict()
        # For unrecognized models upstream returns 0.0 when pricing is unavailable.
        if official["avg_agent_cost"] == 0:
            official["avg_agent_cost"] = None
    successes = sum(is_successful(sim.reward_info.reward) for sim in simulations)
    return {
        "started": len(records),
        "not_started": expected - len(records),
        "status": dict(Counter(row["status"] for row in records)),
        "termination": dict(Counter(sim.termination_reason.value for sim in simulations)),
        "reward_failure_reasons": dict(reward_failures),
        "error_types": dict(Counter(row["error_type"] for row in records if row.get("error_type"))),
        "scored_successes": successes,
        "full_plan_success_floor": successes / expected if not smoke else None,
        "scored_mean_reward": (
            statistics.mean(sim.reward_info.reward for sim in simulations) if simulations else None
        ),
        "official_full_domain_metrics": official,
        "simulation_seconds": round_timings(
            [row["elapsed_seconds"] for row in records if row.get("elapsed_seconds") is not None]
        ),
        "provider_requests": add_counters(records, "provider_requests"),
        "provider_status": add_counters(records, "provider_status"),
        "provider_tokens": add_counters(records, "provider_tokens"),
        "recorded_native_operations": sum(
            len((row.get("audit") or {}).get("operations", [])) for row in records
        ),
        "recorded_native_rejections": sum(
            len((row.get("audit") or {}).get("rejections", [])) for row in records
        ),
    }


def provider_report(path: Path) -> dict | None:
    if not path.is_file():
        return None
    checks = []
    failures = Counter()
    grouped = defaultdict(list)
    stopped = []
    for line in path.read_text(encoding="utf-8").splitlines():
        try:
            record = json.loads(line)
        except json.JSONDecodeError:
            # A host killed during a write can leave one incomplete line.
            failures["incomplete_provider_record"] += 1
            continue
        if record.get("usage_percent"):
            checks.append(record)
        if failure := record.get("failure"):
            failures[failure] += 1
        if stop := record.get("provider_stop"):
            stopped.append(stop)
        session = record.get("session", "").split("-")
        if len(session) == 6 and session[0] == "tau2" and "http" in record:
            grouped[f"{session[2]}_{session[-1]}"].append(record)
    groups = {}
    for group, records in grouped.items():
        cost = defaultdict(list)
        billing = Counter()
        for row in records:
            usage = row.get("usage") or {}
            opencode = usage.get("opencode") or {}
            if source := opencode.get("billing_source"):
                billing[source] += 1
            for name, value in {
                "charged_usd": usage.get("cost"),
                "list_usd": opencode.get("list_cost"),
                "go_allowance_usd": opencode.get("allowance", row.get("allowance")),
            }.items():
                if isinstance(value, (int, float)) and not isinstance(value, bool):
                    cost[name].append(value)
        groups[group] = {
            "request_status": dict(Counter(str(row["http"]) for row in records)),
            "request_ms": round_timings(
                [row["elapsed_ms"] for row in records if row.get("elapsed_ms") is not None]
            ),
            "billing_source": dict(billing),
            "cost": {
                name: {"total": round(math.fsum(values), 8), "request_count": len(values)}
                for name, values in cost.items()
            },
        }
    return {
        "usage_check_count": len(checks),
        "first_usage_percent": checks[0]["usage_percent"] if checks else None,
        "last_usage_percent": checks[-1]["usage_percent"] if checks else None,
        "last_usage_resets_at": checks[-1].get("usage_resets_at") if checks else None,
        "last_usage_exhausted_windows": checks[-1].get("usage_exhausted_windows")
        if checks
        else None,
        "stops": stopped,
        "broker_failures": dict(failures),
        "arm_role_requests": groups,
    }


def matched_repeat_metrics(
    task_ids: list[str], trials: int, arm_scores: dict[str, dict[tuple[str, int], bool]]
) -> dict:
    complete = [
        task
        for task in task_ids
        if all((task, trial) in scores for scores in arm_scores.values() for trial in range(trials))
    ]
    metrics = {}
    if complete:
        for arm, scores in arm_scores.items():
            successes = [sum(scores[task, trial] for trial in range(trials)) for task in complete]
            metrics[arm] = {
                f"pass_hat_{k}": statistics.mean(
                    pass_hat_k(trials, count, k) for count in successes
                )
                for k in range(1, trials + 1)
            }
    return {
        "eligible_task_count": len(complete),
        "planned_task_count": len(task_ids),
        "eligible_task_ids": complete,
        "trials_per_task": trials,
        "metrics_by_arm": metrics,
    }


def write_reports(output: Path, ledger: Ledger, plan: dict, tasks: list[Task]) -> dict:
    records = list(ledger.records())
    expected = len(tasks) * len(plan["seeds"])
    summaries = {}
    arm_scores = {}
    for arm in plan["arms"]:
        selected = [row for row in records if row["arm"] == arm]
        scored = [row for row in selected if row["status"] == "scored"]
        simulations = [SimulationRun.model_validate(row["simulation"]) for row in scored]
        official = get_info(
            domain=plan["domain"],
            agent="llm_agent" if arm == "upstream" else "lunima",
            user=plan["simulator"],
            llm_agent=plan["model"],
            llm_args_agent=plan["model_args"],
            llm_user=plan["model"],
            llm_args_user=plan["model_args"],
            num_trials=len(plan["seeds"]),
            max_steps=plan["max_steps"],
            max_errors=plan["max_errors"],
            seed=plan["seed"],
        )
        official.git_commit = plan["upstream"]
        results = Results(info=official, tasks=tasks, simulations=simulations)
        write_json(output / f"{arm}-results.json", results.model_dump(mode="json"))
        summaries[arm] = summarize_arm(selected, results, expected, smoke=plan["smoke"])
        arm_scores[arm] = {
            (sim.task_id, sim.trial): is_successful(sim.reward_info.reward) for sim in simulations
        }
    paired = Counter()
    baseline, native = arm_scores["upstream"], arm_scores["lunima"]
    for key in baseline.keys() & native.keys():
        pair = {
            (False, False): "both_failed",
            (False, True): "lunima_only",
            (True, False): "upstream_only",
            (True, True): "both_passed",
        }[baseline[key], native[key]]
        paired[pair] += 1
    transcript_fields = {"simulation", "unscored_simulation", "partial_trajectory"}
    cases = [
        {key: value for key, value in row.items() if key not in transcript_fields}
        for row in records
    ]
    finished = [row["finished_at"] for row in records if row["finished_at"]]
    summary = {
        "plan": plan,
        "stop": ledger.stop_reason(),
        "quota_canary": ledger.canary(),
        "cooldown_not_before": ledger.next_cooldown(),
        "cleared_stops": ledger.cleared_stops(),
        "coverage": {
            "planned": expected * len(plan["arms"]),
            "started": len(records),
            "scored": sum(len(scores) for scores in arm_scores.values()),
            "matched_scored_pairs": sum(paired.values()),
        },
        "wall_seconds": round(max(finished) - min(row["started_at"] for row in records), 3)
        if finished
        else None,
        "arms": summaries,
        "provider": provider_report(output / "provider.jsonl"),
        "matched_scored_outcomes": dict(paired),
        "matched_complete_task_metrics": (
            matched_repeat_metrics(plan["task_ids"], len(plan["seeds"]), arm_scores)
            if not plan["smoke"]
            else None
        ),
        "cases": cases,
    }
    write_json(output / "summary.json", summary)
    return summary
