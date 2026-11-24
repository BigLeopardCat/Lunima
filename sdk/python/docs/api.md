# Python public API

English · [简体中文](api.zh-CN.md)

Import the runtime, tasks, extension types, and exceptions from `lunima`. The wheel includes a matching Python host and native executable and provides their private stdio protocol. Read the installed version with `importlib.metadata.version("lunima")`.

## Lifecycle and context

Open a scheduler owner with `async with Runtime(model=..., tools=..., sqlite=...)`, or use `postgres=...` for PostgreSQL. Configure between 1 and 256 execution slots. Share the runtime within one event loop. For each authenticated request, the host creates a `Context(tenant, subject, conversation, agent)`. If several service instances share a database, route their requests to its scheduler owner.

`await runtime.submit(ctx, goal, grants=[...], command_id=...)` returns a `Task` after admission. Save the command ID for retries. Repeating the same submission in the same context returns the existing task. Reusing that ID with a different payload raises `Conflict`. Include the goal version you observed when changing state. A blank command ID raises `ValueError`.

`Runtime(context_policy=ContextPolicy(...), ...)` supplies a bounded `ModelInput["context_items"]` array. A task can grant individual memory topics, its conversation history and specific document collections. Entries reference the current revision and source location. [Cited context and document retrieval](retrieval.md)

## Controls and intermediate states

- `await task.snapshot()` returns a typed `Snapshot` containing the current version, observations, artifact, and event cursor. A snapshot also includes any plan, collaborators, progress, or reasons for waiting. The model proposes its next decision from this snapshot.
- `await task.steer(text, version=n)` appends a requirement. Pass `replace=True` to replace the goal. The returned `ControlReceipt` records the new version and in-flight work. A control receipt can arrive while all execution slots are occupied.
- `await task.reply(request, text, version=n)` answers a pending question. `await task.decide(request, allow=True, version=n)` approves a specific delivery. `await task.release(version=n)` releases the `pause_before` checkpoint specified at submission. `await task.set_priority(urgent=True, version=n)` changes scheduling priority.
- `await task.wait(states=["waiting"], timeout=10)` returns a snapshot when the task reaches an intermediate or terminal state. A timeout raises Python's `TimeoutError`. The task remains observable by ID. Use `await task.cancel(version=n)` to persist cancellation.

`Runtime(completion=policy, ...)` accepts a synchronous `(Snapshot, str) -> None` function or its async equivalent. It checks the candidate from `Decision.complete` and the proposed artifact from `Decision.request_delivery`. The default policy accepts an exact tool output from the current version. Controls can be acknowledged while validation runs. [Completion policy example](extensions.md#defining-when-a-task-is-complete)

## Conversation directory

`await runtime.conversations(ctx, limit=20)` lists visible conversations for the authenticated tenant, subject, and agent. Each entry contains the `conversation` ID, a `title` of up to 80 characters, and the `state` of the latest visible task. A room takes its title from the first visible turn's original goal or, for a published background finding, the finding text. Unpublished checks stay private.

Rooms appear newest first by creation order. Continue under the same identity with `before=page["next_before"]`. The cursor is a conversation ID. A `None` cursor marks the end. Page size ranges from 1 to 100. An unknown or inaccessible cursor returns an empty page. Later turns update a room's state and preserve its position. The host selects entries for the model. History access and delegation retain their own context and permission checks.

## Resuming history and events

| What to read | How to resume |
| --- | --- |
| Visible tasks in one conversation | `page = await runtime.history(ctx, limit=20)` returns each page in creation order, oldest first. Pass `before=page["next_before"]` for an earlier page. A `None` cursor marks the end. Page size ranges from 1 to 100. |
| Events for one task | Open `task = runtime.task(ctx, task_id)`. Page with `await task.events(after=n)` or subscribe with `async for event in task.stream(after=n)`. Save the last `event["sequence"]` to reconnect. |

History cursors belong to their original tenant, subject, conversation, and agent. For a new turn, pass `before=current_task_id` to read the preceding visible turns. The host chooses which ones to give the model. Tasks submitted while paging backward appear on a fresh first page. An event subscription reads persisted events through the terminal snapshot's cursor. To see a receipt from an older version that arrives later, read after your last sequence again.

## Errors and limits

`NotFound` means the record is outside the supplied context or does not exist. `Conflict` means a command ID or goal version conflicts with persisted state. Both extend `LunimaError`. Inspect task state, `problem`, and pending receipts for model and tool outcomes. After restarting the host, reopen the runtime to read a task or reconcile an outstanding operation.

A tool can publish progress for its current version with `await call.progress(text)`. A `False` return value means the operation has lost permission to publish. The maximum size of one message exchanged with the native process is 8 MiB. For larger artifacts, store a reference in the tool receipt. [Extensions and receipts](extensions.md)
