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

[Task and event API](api.md) · [Trace contract tests](../tests/test_trace.py) · [Behavior evaluation](evaluation.md)
