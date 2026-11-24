"""Offline catalog comparison over frozen, simulated Airline tool traces."""

from __future__ import annotations

import argparse
import hashlib
import inspect
import json
import os
import statistics
import sys
from pathlib import Path
from typing import Any
from unittest.mock import patch

BENCH = Path("target/tau2-bench")
ARMS = ("upstream", "lunima")


def compact_json(value: Any) -> bytes:
    return json.dumps(value, ensure_ascii=False, separators=(",", ":")).encode("utf-8")


def digest(path: Path) -> str:
    return hashlib.sha256(path.read_bytes()).hexdigest()


def first_user_and_tool(messages: list[dict[str, Any]]) -> tuple[str | None, str | None]:
    first_user = next(
        (
            (i, m["content"])
            for i, m in enumerate(messages)
            if m.get("role") == "user"
            and isinstance(m.get("content"), str)
            and m["content"].strip()
        ),
        None,
    )
    if first_user is None:
        return None, None
    i, utterance = first_user
    trace = messages[i + 1 :]
    response_indices = {
        m["id"]: j for j, m in enumerate(trace) if m.get("role") == "tool" and m.get("id")
    }
    for j, message in enumerate(trace):
        if message.get("role") != "assistant":
            continue
        for call in message.get("tool_calls") or []:
            if response_indices.get(call.get("id"), -1) > j:
                return utterance, call["name"]
    return utterance, None


def distribution(values: list[int]) -> dict[str, int | float | None]:
    return {
        "min": min(values, default=None),
        "median": statistics.median(values) if values else None,
        "mean": round(statistics.mean(values), 2) if values else None,
        "max": max(values, default=None),
    }


def metrics(rows: list[dict[str, Any]], eager_bytes: int) -> dict[str, Any]:
    size = [row["top5_plus_one_bytes"] for row in rows]
    top5 = sum(row["first_tool_in_top5"] for row in rows)
    top1 = sum(row["first_tool_is_top1"] for row in rows)
    return {
        "episodes": len(rows),
        "first_tool_in_top5": top5,
        "first_tool_in_top5_pct": round(100 * top5 / len(rows), 2) if rows else None,
        "first_tool_is_top1": top1,
        "first_tool_is_top1_pct": round(100 * top1 / len(rows), 2) if rows else None,
        "returned_summaries": distribution([len(row["retrieved_ids"]) for row in rows]),
        "empty_result_episodes": sum(not row["retrieved_ids"] for row in rows),
        "unknown_first_tools": sum(not row["first_tool_known"] for row in rows),
        "top5_summary_bytes": distribution([row["top5_summary_bytes"] for row in rows]),
        "top5_plus_one_bytes": distribution(size),
        "mean_reduction_vs_eager_openai_pct": (
            round(100 * (1 - statistics.mean(size) / eager_bytes), 2) if size else None
        ),
    }


def parse_args() -> argparse.Namespace:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream-root", type=Path, default=BENCH / "upstream")
    parser.add_argument(
        "--upstream-archive", type=Path, help="Optional copy of the pinned upstream ZIP."
    )
    parser.add_argument("--results-dir", type=Path, default=BENCH / "hosted")
    parser.add_argument(
        "--output", type=Path, default=Path("target/tool-discovery-comparison/comparison.json")
    )
    return parser.parse_args()


def main() -> None:
    args = parse_args()
    source_tools = args.upstream_root / "src/tau2/domains/airline/tools.py"
    if not source_tools.is_file():
        raise SystemExit(
            "Install or extract the pinned τ²-bench source first. Use --upstream-root for a different cache."
        )
    paths = {arm: args.results_dir / f"{arm}-results.json" for arm in ARMS}
    if args.output.resolve().is_relative_to(args.results_dir.resolve()):
        raise SystemExit("--output must be outside the recorded evaluation directory.")
    sys.path.insert(0, str((args.upstream_root / "src").resolve()))
    os.environ["TAU2_DATA_DIR"] = str((args.upstream_root / "data").resolve())
    from lunima import ToolCatalog

    # Upstream imports load_dotenv. The offline replay needs no provider configuration.
    with patch("dotenv.load_dotenv", return_value=False):
        from tau2.domains.airline.tools import AirlineTools

    # Generating schema only requires bound methods. Do not open the simulated business database or execute tools.
    toolkit = AirlineTools(None)
    tools = toolkit.get_tools()
    eager = [tool.openai_schema for tool in tools.values()]
    definitions = []
    for name, schema in zip(tools, eager, strict=True):
        function = schema["function"]
        assert function["name"] == name
        effect = toolkit.tool_type(name).value
        definitions.append(
            {
                "tool": name,
                "description": function["description"],
                "effect": effect if effect in {"read", "write"} else "unknown",
                "input_schema": function["parameters"],
                "receipt": "The upstream environment's response to this exact call.",
            }
        )
    catalog = ToolCatalog.from_task({"tools": definitions})
    eager_size = len(compact_json(eager))
    sdk_eager_size = len(compact_json([catalog.describe(name) for name in tools]))
    names_size = len(compact_json(list(tools)))
    episodes = []
    input_hashes = {}
    arms = {}
    for arm, source in paths.items():
        original_digest = digest(source)
        result = json.loads(source.read_text(encoding="utf-8"))
        success = [
            row
            for row in result["simulations"]
            if (row.get("reward_info") or {}).get("reward") == 1
        ]
        selected = []
        exclusions = {"missing_first_utterance": 0, "no_observed_tool_after_first_utterance": 0}
        for simulation in success:
            query, first_tool = first_user_and_tool(simulation["messages"])
            if query is None:
                exclusions["missing_first_utterance"] += 1
                continue
            if first_tool is None:
                exclusions["no_observed_tool_after_first_utterance"] += 1
                continue
            summaries = catalog.search(query, limit=5)
            ids = [summary["id"] for summary in summaries]
            expanded = catalog.describe(ids[0]) if ids else None
            selected.append(
                {
                    "arm": arm,
                    "task": simulation["task_id"],
                    "trial": simulation["trial"],
                    "first_executed_tool": first_tool,
                    "first_tool_known": first_tool in tools,
                    "retrieved_ids": ids,
                    "first_tool_in_top5": first_tool in ids,
                    "first_tool_is_top1": ids[:1] == [first_tool],
                    "top5_summary_bytes": len(compact_json(summaries)),
                    "top5_plus_one_bytes": len(
                        compact_json({"summaries": summaries, "tool": expanded})
                    ),
                }
            )
        if digest(source) != original_digest:
            raise ValueError(f"Frozen input changed while reading: {source}")
        input_hashes[source.as_posix()] = original_digest
        arms[arm] = {
            "available_simulations": len(result["simulations"]),
            "reward_one_simulations": len(success),
            "exclusions": exclusions,
            **metrics(selected, eager_size),
        }
        episodes.extend(selected)
    catalog_file = Path(inspect.getfile(ToolCatalog))
    appendix = {
        "method": {
            "query": "First nonempty chronological simulated user utterance, unmodified; no later turn or task metadata is used by the catalog.",
            "first_observed_tool": "First chronological assistant call after that utterance with a later tool response of the same ID, including calls whose result reports an error.",
            "size": "UTF-8 compact JSON bytes. Eager is the full upstream OpenAI tool array; staged is {summaries, tool} with an SDK top-five search and the best-ranked result expanded. HTTP, tokenization, prompt text and discovery calls are excluded.",
            "scope": "Only frozen cached simulations with official reward=1 and an observed tool qualify. Episodes from the two arms can share task and trial; the pooled statistic is descriptive. The first-tool overlap measures agreement with historical behavior, not correctness or end-to-end task success.",
            "data": "Only synthetic benchmark utterances are ranked. Utterances, arguments and results are not written to this report.",
        },
        "digests": {
            **input_hashes,
            "official_airline_tools_source_sha256": digest(source_tools),
            "official_source_archive_sha256": digest(args.upstream_archive)
            if args.upstream_archive
            else None,
            "official_openai_schema_sha256": hashlib.sha256(compact_json(eager)).hexdigest(),
            "current_sdk_catalog_py_sha256": digest(catalog_file),
            "current_sdk_lexical_py_sha256": digest(catalog_file.with_name("_lexical.py")),
        },
        "catalog": {
            "official_airline_tools": len(tools),
            "eager_openai_schema_bytes": eager_size,
            "eager_sdk_full_descriptions_bytes": sdk_eager_size,
            "all_tool_names_bytes": names_size,
            "all_tool_names_vs_eager_openai_pct": round(100 * names_size / eager_size, 2),
        },
        "arms": arms,
        "pooled": metrics(episodes, eager_size),
        "episodes": episodes,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(
        json.dumps(appendix, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(json.dumps({key: appendix[key] for key in ("catalog", "arms", "pooled")}, indent=2))


if __name__ == "__main__":
    main()
