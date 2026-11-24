"""Run a fixed public BFCL slice in Inspect, with or without Lunima dispatch."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
from collections.abc import Iterator
from importlib.metadata import version
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from inspect_ai import Task, eval
from inspect_ai.dataset import Sample
from inspect_ai.model import (
    ChatCompletionChoice,
    ChatMessageAssistant,
    ChatMessageUser,
    ModelOutput,
    ModelUsage,
    get_model,
)
from inspect_ai.solver import Generate, Solver, TaskState, solver
from inspect_ai.tool import ToolCall as InspectToolCall
from inspect_ai.tool import ToolInfo, ToolParams
from inspect_evals.bfcl.bfcl import bfcl_scorer, bfcl_solver, single_turn_record_to_sample
from inspect_evals.bfcl.data import BFCLRecord
from inspect_evals.bfcl.utils import create_tool_info_from_dict

from lunima import Context, Decision, Grant, ModelInput, Runtime, Tool, ToolCall, ToolDefinition

DATA_SHA256 = "3bb6dfa5f0c68ad403c9ec50b00db2bb3b4cc9b38ab1ff33f48fe30d853d3a0a"
CASES = {
    "multiple": ("multiple_1", "multiple_2", "multiple_5", "multiple_8"),
    "irrelevance": ("irrelevance_12", "irrelevance_15"),
}
RESOURCE = "public-bfcl-fixture"
MOCK = "mockllm/bfcl-replay"
EXTERNAL_REPLAY = "mockllm/bfcl-captured-replies"
RECEIPT = "Recorded an inert public benchmark call."


def load_samples(path: Path) -> Iterator[Sample]:
    if hashlib.sha256(path.read_bytes()).hexdigest() != DATA_SHA256:
        raise ValueError("Expected the official bfcl-eval 2026.3.23 wheel")
    with ZipFile(path) as wheel:
        for category, ids in CASES.items():
            name = f"BFCL_v4_{category}.json"
            rows = [json.loads(line) for line in wheel.read(f"bfcl_eval/data/{name}").splitlines()]
            selected = {row["id"]: row for row in rows if row["id"] in ids}
            answers = {}
            if category == "multiple":
                answer_bytes = wheel.read(f"bfcl_eval/data/possible_answer/{name}")
                answers = {
                    row["id"]: row["ground_truth"]
                    for row in map(json.loads, answer_bytes.splitlines())
                }
            for case_id in ids:
                record = BFCLRecord(
                    **selected[case_id],
                    category_name=category,
                    turns=1,
                    language="python",
                    ground_truth=answers[case_id] if answers else [],
                )
                yield single_turn_record_to_sample(record)


def replay_outputs() -> Iterator[ModelOutput]:
    """Known inputs for a deterministic transport check."""
    calls = (
        ("math_triangle_area_heron", {"side1": 3, "side2": 4, "side3": 5}),
        ("country_info_capital", {"country": "Brazil"}),
        (
            "weather_get_by_coordinates_date",
            {"coordinates": [46.603354, 1.888334], "date": "2019-12-13"},
        ),
        (
            "realestate_find_properties",
            {
                "location": "San Diego",
                "propertyType": "villa",
                "bedrooms": 3,
                "budget": {"min": 300000, "max": 400000},
            },
        ),
    )
    for index, (name, arguments) in enumerate(calls):
        output = ModelOutput.for_tool_call(MOCK, name, arguments, tool_call_id=f"replay-{index}")
        output.usage = ModelUsage(input_tokens=0, output_tokens=0, total_tokens=0)
        yield output
    for _ in CASES["irrelevance"]:
        output = ModelOutput.from_content(MOCK, "No relevant tool is available.")
        output.usage = ModelUsage(input_tokens=0, output_tokens=0, total_tokens=0)
        yield output


def export_requests(path: Path, samples: list[Sample]) -> None:
    requests = []
    for sample in samples:
        tools = [create_tool_info_from_dict(doc) for doc in sample.metadata["tools"]]
        requests.append(
            {
                "id": sample.id,
                "messages": sample.metadata["raw_question"],
                "tools": [
                    {
                        "type": "function",
                        "function": {
                            "name": info.name,
                            "description": info.description,
                            "parameters": info.parameters.model_dump(exclude_none=True),
                        },
                    }
                    for info in tools
                ],
            }
        )
    path.parent.mkdir(parents=True, exist_ok=True)
    data = json.dumps(requests, ensure_ascii=False, indent=2) + "\n"
    path.write_bytes(data.encode())


def captured_outputs(data: bytes, samples: list[Sample]) -> Iterator[ModelOutput]:
    rows = json.loads(data)
    replies = {row["id"]: row["message"] for row in rows}
    if len(rows) != len(samples) or set(replies) != {sample.id for sample in samples}:
        raise ValueError("Expected one captured assistant message per fixed BFCL sample ID")
    for sample in samples:
        message = replies[sample.id]
        if message["role"] != "assistant":
            raise ValueError(f"Sample {sample.id} did not return an assistant message")
        calls = []
        for call in message.get("tool_calls") or []:
            if call["type"] != "function":
                raise ValueError(f"Sample {sample.id} did not return a function call")
            function = call["function"]
            try:
                arguments = json.loads(function["arguments"])
                if not isinstance(arguments, dict):
                    raise ValueError("arguments must decode to an object")
                error = None
            except (TypeError, ValueError):
                arguments, error = {}, "Invalid function arguments in captured reply"
            calls.append(
                InspectToolCall(
                    id=call["id"], function=function["name"], arguments=arguments, parse_error=error
                )
            )
        yield ModelOutput(
            model=EXTERNAL_REPLAY,
            choices=[
                ChatCompletionChoice(
                    message=ChatMessageAssistant(
                        content=message.get("content") or "", tool_calls=calls
                    ),
                    stop_reason="tool_calls" if calls else "stop",
                )
            ],
            usage=ModelUsage(input_tokens=0, output_tokens=0, total_tokens=0),
        )


@solver
def lunima_dispatch() -> Solver:
    async def solve(state: TaskState, generate: Generate) -> TaskState:
        if len(state.messages) != 1 or not isinstance(state.messages[0], ChatMessageUser):
            raise ValueError("Expected a single BFCL user prompt")
        discovered = [create_tool_info_from_dict(doc) for doc in state.metadata["tools"]]
        dispatches: list[ToolCall] = []
        proposals = []

        def record(call: ToolCall) -> str:
            dispatches.append(call)
            return RECEIPT

        tools = {
            info.name: Tool(
                record,
                resources=(RESOURCE,),
                definition=ToolDefinition(
                    info.description,
                    info.parameters.model_dump(exclude_none=True),
                    "read",
                    RECEIPT,
                ),
            )
            for info in discovered
        }
        if len(tools) != len(discovered):
            raise ValueError("Duplicate tool name after BFCL normalization")

        async def decide(snapshot: ModelInput) -> Decision:
            if snapshot["observations"] or snapshot.get("tool_feedback"):
                return Decision.complete(RECEIPT)
            state.messages = [ChatMessageUser(content=snapshot["goal"])]
            visible = {item["tool"]: item for item in snapshot["tools"]}
            # The upstream single-turn solver supplies ToolInfo via extend().
            state.tools.extend(
                ToolInfo(
                    name=info.name,
                    description=visible[info.name]["description"],
                    parameters=ToolParams.model_validate(visible[info.name]["input_schema"]),
                )
                for info in discovered
                if info.name in visible
            )
            await generate(state, tool_calls="none")
            proposals.extend(state.output.message.tool_calls or [])
            if len(proposals) != 1 or proposals[0].parse_error:
                return Decision.complete("Single-turn benchmark inference finished.")
            call = proposals[0]
            if call.function not in tools:
                return Decision.complete("Tool unavailable in this benchmark case.")
            return Decision.call(call.function, RESOURCE, call.arguments)

        context = Context("benchmark", "synthetic-user", str(state.sample_id), "bfcl")
        with TemporaryDirectory(prefix="lunima-bfcl-") as folder:
            # A valid no-tool proposal also terminates a single-turn benchmark.
            async with Runtime(
                sqlite=Path(folder) / "case.sqlite",
                tools=tools,
                model=decide,
                workers=1,
                completion=lambda _snapshot, _candidate: None,
            ) as runtime:
                task = await runtime.submit(
                    context,
                    state.messages[0].text,
                    grants=[Grant(name, RESOURCE) for name in tools],
                )
                result = await task.wait(timeout=45)
                if result["state"] != "completed":
                    problem = result["problem"] if str(state.model) == MOCK else ""
                    raise RuntimeError(f"Native task {task.id} ended {result['state']}: {problem}")

        actual = [(call.tool, json.loads(call.input)) for call in dispatches]
        persisted = [
            (row["action"]["tool"], json.loads(row["action"]["input"]))
            for row in result["observations"]
            if row["output"] == RECEIPT and row["action"]["resource"] == RESOURCE
        ]
        if actual != persisted or len(result["observations"]) != len(actual):
            raise RuntimeError(f"Native task {task.id} did not persist the captured dispatches")
        state.metadata["lunima"] = {
            "task": task.id,
            "operations": [call.operation for call in dispatches],
            "dispatch_matches_proposal": actual
            == [(call.function, call.arguments) for call in proposals],
        }
        # Inspect's BFCL scorer reads the assistant's original proposal.
        return state

    return solve


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--data-wheel", type=Path, required=True)
    parser.add_argument("--log-dir", type=Path, default=Path("target/bfcl-inspect"))
    parser.add_argument("--provider-only", action="store_true")
    source = parser.add_mutually_exclusive_group()
    source.add_argument("--model", help="Inspect model ID for an explicitly authorized run")
    source.add_argument("--export-requests", type=Path, help="Write public function-calling inputs")
    source.add_argument("--responses", type=Path, help="Replay captured assistant messages")
    args = parser.parse_args()
    samples = list(load_samples(args.data_wheel))
    if args.export_requests:
        export_requests(args.export_requests, samples)
        return 0
    deterministic_replay = args.model is None and args.responses is None
    metadata = {
        "bfcl_wheel_sha256": DATA_SHA256,
        "deterministic_replay": deterministic_replay,
        "lunima_sdk": version("lunima"),
    }
    if args.responses:
        capture = args.responses.read_bytes()
        metadata["captured_responses_sha256"] = hashlib.sha256(capture).hexdigest()
        model = get_model(EXTERNAL_REPLAY, custom_outputs=captured_outputs(capture, samples))
    else:
        model = args.model or get_model(MOCK, custom_outputs=replay_outputs())
    name = "bfcl_provider" if args.provider_only else "bfcl_lunima"
    args.log_dir.mkdir(parents=True, exist_ok=True)
    os.environ.setdefault("INSPECT_TRACE_FILE", str(args.log_dir.resolve() / f"{name}.trace.log"))
    if os.name == "nt":
        os.environ.setdefault("WIN_PD_OVERRIDE_LOCAL_APPDATA", str(args.log_dir.resolve()))
    task = Task(
        name=name,
        dataset=samples,
        solver=bfcl_solver() if args.provider_only else lunima_dispatch(),
        scorer=bfcl_scorer(),
        metadata=metadata,
    )
    logs = eval(
        task,
        model=model,
        log_dir=str(args.log_dir),
        max_samples=1,
        max_retries=0,
        ctl_server=False,
        log_realtime=False,
        log_model_api=False,
    )
    log = logs[0]
    print(f"{name} / Lunima SDK {version('lunima')} / {log.location}")
    if log.status != "success" or len(log.samples or []) != sum(map(len, CASES.values())):
        return 1
    if deterministic_replay:
        for sample in log.samples or []:
            # Inspect Evals 0.30.0 compares the nested budget as a whole.
            expected = 0 if sample.id == "multiple_8" else 1
            if not sample.scores or not all(
                score.value == expected for score in sample.scores.values()
            ):
                return 1
            if not args.provider_only and not sample.metadata.get("lunima", {}).get(
                "dispatch_matches_proposal"
            ):
                return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
