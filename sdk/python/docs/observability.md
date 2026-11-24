# Observe task traces

English · [简体中文](observability.zh-CN.md)

Use `Task.trace()` to inspect state changes, link a dispatch to its receipt, and see which goal version owns a late result. SQLite and PostgreSQL persist diagnostic metadata with each event. Open the task with the authenticated user's `Context`. The tenant, subject, conversation, and agent must all match. Out-of-scope reads raise `NotFound`.

## Trace fields

| Field | Meaning |
| --- | --- |
| `task` | The task ID shared by all rows for this task. |
| `sequence` | Durable, task-local event number. Rows are returned in ascending order. Use it for ordering, deduplication, and checkpoints. |
| `kind` | Event type, such as `dispatched`, `progress`, `observed`, or `completed`. |
| `occurred_at_ms` | Unix time in milliseconds on the database clock when the event was recorded. It can be missing. Several events may share a timestamp. |
| `version` | The goal version that produced the event. It can be missing. When an old operation finishes after a revision, its receipt retains the original version. |
| `operation` | Associated operation ID. Ordinary task state events and historical rows without a recorded association use `None`. |

These six fields are the entire diagnostic row. Goals, inputs, tool names and arguments, receipt bodies, progress text, reviewer identities, and model output remain in their respective scoped APIs. Aggregate by `kind` for metrics. To inspect an individual tool call, group rows for that task by `operation`.

For an approved call, `action_approval_requested`, `action_approved`, `dispatched`, and `observed` carry the same operation ID, as does any `progress` emitted by the tool. The request means the call is waiting for a decision. `observed` means the kernel recorded its receipt. Use the task state for the relevant version to determine whether the task delivered an artifact.

## Resuming after a restart

`after` is the last processed sequence, or `0` for the first page. `limit` defaults to `100` and accepts values from `1` through `200`. Pages contain only records with a sequence greater than `after`. An empty page means the reader has reached the present end of the trace.

```python
async def export_available(runtime, context, task_id, cursor, consume_page):
    task = runtime.task(context, task_id)
    while rows := await task.trace(after=cursor, limit=100):
        await consume_page(rows)
        cursor = rows[-1]["sequence"]
    return cursor
```

Persist the cursor after successful consumption and deduplicate using `(task, sequence)`. Reopen the same task ID with the original context after restart. Each task has its own sequence. Database clock values can tie or change after a clock adjustment. Use the sequence to order events within a task.

A read-only tool allowed to overlap goal revisions can finish after the new version has already emitted `completed`. Reading past the saved cursor then returns `observed` for the older version. `Task.stream()` serves interactive consumers that need event bodies and ends when the task is terminal and all currently recorded events have been read. A host tracking late receipts can call `trace()` again afterward.

A database upgrade preserves `task`, `sequence`, and `kind` for old rows. If the previous schema lacked timestamps, goal versions, or operation IDs, those fields remain `None` in historical records. New events record a time and version, plus an operation ID where applicable. Preserve missing values when exporting history so a migration timestamp cannot be mistaken for execution time.

## Diagnose a slow first tool call

`await runtime.metrics()` samples one scheduler owner. Serve these aggregate counts through the host's administrative telemetry. They cover all contexts using that database. Use `await task.timing()` on the authenticated task to inspect a single goal. Pass `version=1` to inspect an earlier version after steering.

| A sample contains | Interpretation |
| --- | --- |
| `workers`, `occupied_slots`, `queued` | Configured workers, goal versions currently claimed by workers, and runnable versions still waiting for a claim. Paused tasks enter the runnable count once eligible to resume. Counts are sampled while work continues. |
| `model_slots`, `tool_slots` | Workers inside model and tool execution callbacks respectively. An occupied worker can also be checking a receipt, validating a proposal, or committing a transition. |
| `model_calls`, `tool_calls`, `model_time_ms`, `tool_time_ms` | Number of callbacks that returned, including errors, and the sum of their monotonic durations since this scheduler started. Parallel durations add together. A verified tool retry increments the physical call count. |

The following code runs in a host with an open runtime and an authenticated task.

```python
capacity = await runtime.metrics()
first = await task.timing()
if first["worker_started_at_ms"] is None and capacity["queued"]:
    print("Runnable backlog", capacity["queued"], "occupied slots", capacity["occupied_slots"])
if first["model_outcome"] == "timeout":
    print("First model callback timed out after", first["model_elapsed_ms"], "ms")
```

| Persisted milestone | What it measures |
| --- | --- |
| `admitted_at_ms` → `worker_started_at_ms` | Time from accepting or changing the goal to the first worker database read for that goal version. Compare this with occupied slots and queue depth. A version waiting for a prior receipt can also spend time here. |
| `worker_started_at_ms` → `model_started_at_ms` | Time from the worker starting to read this goal to entering its first model callback. Includes loading the persisted task snapshot and any preceding recovery or holds. Check the trace for those transitions. |
| `model_elapsed_ms`, `model_outcome` | Duration of the first model callback on a monotonic clock. A decision gives `returned`, an explicit `ModelRateLimited` gives `rate_limited`, and Python `TimeoutError` or Rust I/O `TimedOut` gives `timeout`. Other exceptions give `error`. The duration includes SDK transport, context assembly and the model adapter. |
| `model_finished_at_ms` → `dispatched_at_ms` | Time from the first model return to the first committed tool dispatch. Further model turns, validation, approval, and task waits can occur here. |
| `dispatched_at_ms` → `observed_at_ms` | Time to the first matching operation receipt. A late or reconciled receipt retains the original goal version. |

Timestamps use the database clock. Missing milestones are `None`. A task that asks a question can finish its first model call without dispatching a tool. If the process exits during that callback its start survives, and the missing result remains unknown. Upgrades preserve available trace times and leave previously unmeasured model times empty. The timing response contains only the goal version, timestamps, elapsed time, and outcome.

## Limit new work for a task

```python
from lunima import ExecutionLimits

task = await runtime.submit(
    context,
    goal,
    grants=grants,
    limits=ExecutionLimits(max_tool_calls=2, deadline_ms=deadline_utc_ms),
    command_id=stable_submission_id,
)
# An authorized host can change the policy on the current version.
await task.set_limits(ExecutionLimits(max_tool_calls=3), version=1, command_id=change_id)
```

Both limits are optional. `deadline_ms` is an absolute Unix time in milliseconds, checked before admitting a model callback or dispatching a tool. A call already admitted can finish. Configure provider timeouts in the host to bound an in-flight call. `max_tool_calls` counts distinct committed operation IDs for this task across all goal versions, including operations still in flight. A count of zero allows model decisions while withholding new tool dispatch. Reconciliation can still retrieve a receipt. A verified retry reuses the operation and checks the deadline again. Each separately admitted task has its own budget.

A blocked task exposes `waiting_on` with `kind="execution_limit"` and a `reason` of `deadline` or `max_tool_calls`. The wait releases its worker. `set_limits` replaces both fields, checks the expected goal version, and records a durable command receipt. Extending the policy resumes eligible work while other wait conditions still apply. Cancelling the task prevents later dispatch. Steering reevaluates the new goal under the existing limits and preserves the operation count. Resubmitting the original command compares its original limits, even after a policy update.

Rust hosts use `Scheduler::metrics(&session)` with a session for the same database, `Kernel::first_dispatch_timing_in_context`, `Kernel::submit_limited_in_context`, and `Control::SetLimits`. The base submission APIs default to unlimited execution.

With the candidate wheel installed, run these commands from the repository root. The mixed workload writes its measured stage distributions and receipt checks to the requested report. Replace `<postgres-bin-directory>` with your PostgreSQL binaries to run against an isolated cluster.

```console
python -I -m unittest discover -s sdk/python/tests -p test_runtime_metrics.py -v
python -I scripts/measure-runtime.py --workers 2 --windows 2 8 --tasks 32 --report target/runtime-stages-sqlite.json
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --measure-runtime --workers 2 --windows 2 8 --tasks 32 --report target/runtime-stages-postgres.json
```

On 2026-11-24 the Windows debug wheel ran this workload with two workers, a deterministic model, and 10 ms or 120 ms tool waits. Each row delivered 28 tasks, cancelled four, and reached two simultaneous tool calls. Values are milliseconds at P95. Each column is computed separately.

| Store | Client window | Admission to first dispatch | Admission to worker | Worker to model | First model callback | Model return to dispatch |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| SQLite | 2 | 66 | 14 | 49 | 9 | 5 |
| SQLite | 8 | 260 | 252 | 37 | 27 | 4 |
| Loopback PostgreSQL | 2 | 55 | 12 | 22 | 19 | 13 |
| Loopback PostgreSQL | 8 | 459 | 406 | 16 | 60 | 11 |

With eight clients, the largest part of the delay occurred before a worker started reading the task in both stores. This sample explains queue pressure on this host. A fairness change requires a workload that can identify a class of work repeatedly losing access to a worker.

## Slow model calls and rate limits

In Python, raise `lunima.ModelRateLimited("provider rate limit reached")` from the model adapter when the provider explicitly rejects the request for exceeding a limit. Rust model adapters can return `lunima_core::ModelRateLimited(String)`. This outcome is available in Core 0.4.1 and SDK 0.3.1. Earlier rows retain their recorded classification. An unhandled exception fails the active goal version before tool dispatch. The timing record contains only the classification and measurements.

An application that wants to try a read-only planning call again can honor the provider's `Retry-After` with `Decision.wait_until(key, due_at_ms)`. Store the retry allowance in the plan or check `view.get("timers", [])` for that goal version before scheduling another wait. A callback that returns a wait records `returned` in first-call timing. Join later provider attempts by task ID and goal version to see the whole sequence. `Retry-After` is optional and can contain a delay in seconds or an HTTP date. The fixture uses seconds. [HTTP 429](https://www.rfc-editor.org/rfc/rfc6585.html#section-4) · [Retry-After](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3)

From the repository root with the SDK wheel installed, run the same HTTP workload on both stores. The JSON files include upstream attempts, control acknowledgments, first-dispatch milestones and tool operation IDs.

```console
python -I scripts/measure-model-pressure.py --report target/model-pressure/sqlite.json
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --measure-model-pressure --report target/model-pressure/postgres.json
```

The loopback server holds two model requests for one second after a third task queues. Both controls are acknowledged while the requests are open. A late 200 for the cancelled task and a late 429 for the superseded goal each produce zero dispatches. With one worker, a separate chat completes during a five-second cooldown. After restarting the runtime past the deadline, a transient limit produces two HTTP attempts and one tool receipt. A repeated limit produces two attempts and zero tool calls. These are single observations from the Windows debug wheel.

| Store | Cancel acknowledgment | Goal change acknowledgment | Sibling admission to worker | Sibling first model callback |
| --- | ---: | ---: | ---: | ---: |
| SQLite | 10 ms | 20 ms | 1,037 ms | 15 ms |
| Loopback PostgreSQL 17.12 | 23 ms | 45 ms | 1,083 ms | 25 ms |

To measure a live provider, run the following from a Windows Visual Studio developer shell with an authorized desktop profile. The probe uses the desktop HTTP adapter as a Core `Model` in a temporary SQLite runtime. It sends at most four synthetic requests and writes timings, numerical HTTP status and receipt counts. In the desktop chat itself, provider calls run as `model.reply` or `model.plan` tool operations and have a `model_transport` diagnostic.

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path $PWD 'target/model-pressure/live.json'
cargo test --locked -p lunima-desktop assess_live_model_pressure -- --ignored
```

On November 24, 2026, all four hosted requests returned HTTP 200. Two requests overlapped for 7.251 s from send to response headers. The cancellation took 300 ms and the goal change 223 ms. Both acknowledgments preceded the respective provider responses. The independent chat received its tool receipt 10.016 s before the cancelled request received headers. The independent chat and the revised goal each dispatched once. They spent 7,260 ms and 8,716 ms waiting for a worker, then 3 ms and 2 ms from model return to first dispatch. Sampling a natural 429 and its retry advice remains open.

[Task and event API](api.md) · [Trace contract tests](../tests/test_trace.py) · [Metrics and limits contract tests](../tests/test_runtime_metrics.py) · [Behavior evaluation](evaluation.md)
