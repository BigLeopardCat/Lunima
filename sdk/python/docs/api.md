# Python public API

English · [简体中文](api.zh-CN.md)

Import the runtime, tasks, extension types, and exceptions from `lunima`. The wheel includes a matching Python host and native executable and provides their private stdio protocol. Read the installed version with `importlib.metadata.version("lunima")`.

## Lifecycle and context

Open a scheduler owner with `async with Runtime(model=..., tools=..., sqlite=...)`, or use `postgres=...` for PostgreSQL. Configure between 1 and 256 execution slots. Share the runtime within one event loop. For each authenticated request, the host creates a `Context(tenant, subject, conversation, agent)`. If several service instances share a database, route their requests to its scheduler owner.

`await runtime.submit(ctx, goal, grants=[...], command_id=...)` returns a `Task` after admission. Save the command ID for retries. Repeating the same submission in the same context returns the existing task. Reusing that ID with a different payload raises `Conflict`. Include the goal version you observed when changing state. A blank command ID raises `ValueError`.

`Runtime(context_policy=ContextPolicy(...), ...)` supplies a bounded `ModelInput["context_items"]` array. A task can grant individual memory topics, its conversation history and specific document collections. Entries reference the current revision and source location. [Cited context and document retrieval](retrieval.md)

## Discovering tools in a model callback

For a model-backed Web host, import `ChatCompletionsModel` from `lunima.chat_completions`. Construct it with the service's explicit `base_url`, `model`, `api_key` and optional `timeout`. Pass it as `Runtime(model=adapter, ...)`. Pass `completion=adapter.accept_text` only for workflows where nonempty model-authored prose is sufficient. A business workflow can supply its own receipt-based completion policy. [Runnable Web integration](../examples/web_host/README.md)

The reference adapter sends one non-streaming Chat Completions request per decision. It includes authorized tool schemas, identifies each resource binding by its own function alias, and carries scoped context, tool results and field feedback into subsequent turns. It accepts one function call or a final text response. It distinguishes a connection failure before transmission, a provider rate limit and an uncertain outcome after transmission. It performs no automatic retry or redirect. The Web host can still stream durable task events. Hosts that need token deltas, multiple function calls per response or another provider protocol can replace the model callback.

`ToolCatalog.from_task(task)` takes a fresh snapshot of the structured tools granted to this model callback. Search returns up to five summaries by default. Set `limit` between 1 and 20. Each summary contains the tool ID, a short description, and its effect.

```python
from lunima import ToolCatalog

catalog = ToolCatalog.from_task(task)
matches = catalog.search("search files in the open folder", limit=3)
if len(matches) == 1:
    contract = catalog.describe(matches[0]["id"])
```

For an empty or inconclusive shortlist, browse `page = catalog.names(limit=20)` and describe a relevant ID, or search again with the current step's intent. The list contains visible IDs in sorted order. Pass the last ID of a nonempty page as `after=page[-1]`. The end of the list and an unknown cursor return an empty page.

Search returns an empty list for no matches. Describe returns the full description, exact input schema, effect, and receipt semantics, or `None` for an unknown ID. Both operations read local metadata and omit resource IDs. To execute a selected tool, the host proposes a normal `Decision.call` with an authorized resource. Core checks the live task, grant, and arguments before dispatch.

## Controls and intermediate states

- `await task.snapshot()` returns a typed `Snapshot` containing the current version, observations, artifact, and event cursor. A snapshot also includes any plan, collaborators, progress, or reasons for waiting. The model proposes its next decision from this snapshot.
- `await task.steer(text, version=n)` appends a requirement. Pass `replace=True` to replace the goal. The returned `ControlReceipt` records the new version and in-flight work. A control receipt can arrive while all execution slots are occupied.
- `await task.reply(request, text, version=n)` answers a pending question. `await task.decide(request, allow=True, version=n)` approves a specific delivery. `await task.release(version=n)` releases the `pause_before` checkpoint specified at submission. `await task.set_priority(urgent=True, version=n)` changes scheduling priority.
- `await task.wait(states=["waiting"], timeout=10)` returns a snapshot when the task reaches an intermediate or terminal state. A timeout raises Python's `TimeoutError`. The task remains observable by ID. Use `await task.cancel(version=n)` to persist cancellation.

`Runtime(completion=policy, ...)` accepts a synchronous `(Snapshot, str) -> None` function or its async equivalent. It checks the candidate from `Decision.complete` and the proposed artifact from `Decision.request_delivery`. The default policy accepts an exact tool output from the current version. Controls can be acknowledged while validation runs. [Completion policy example](extensions.md#defining-when-a-task-is-complete)

## Conversation directory

`await runtime.conversations(ctx, limit=20)` lists visible conversations for the authenticated tenant, subject, and agent. Each entry contains the `conversation` ID, a `title` of up to 80 characters, and the `state` of the latest visible task. A room takes its title from the first visible turn's original goal or, for a published background finding, the finding text. Unpublished checks stay private.

Rooms appear newest first by creation order. Continue under the same identity with `before=page["next_before"]`. The cursor is a conversation ID. A `None` cursor marks the end. Page size ranges from 1 to 100. An unknown or inaccessible cursor returns an empty page. Later turns update a room's state and preserve its position. The host selects entries for the model. History access and delegation retain their own context and permission checks.

## Cross-conversation messages and receipts

A host can grant `Grant("conversation.send", "owner-directed")` for an owner-directed message. This authorizes delivery to visible rooms of the same tenant, subject, and agent. The host checks the recipient and text chosen by the owner. The tool input is a JSON object with exactly two fields, `destination` (conversation ID) and `text` (message body).

```python
import json


async def deliver(call):
    message = json.loads(call.input)
    return await runtime.send_conversation_message(
        call.context,
        call.task,
        version=call.version,
        operation=call.operation,
        destination=message["destination"],
        text=message["text"],
    )
```

Core checks the dispatched action, task version, and body, then commits the completed recipient turn and its receipt together. Replaying the operation returns the original turn ID. During recovery, call `await runtime.conversation_message_receipt(ctx, task_id, operation=operation_id)` to look up that ID. A missing receipt returns `None`.

In recipient history, the turn has `origin="message"`, the body in `goal`, and the database's Unix timestamp in `received_at_ms`. The `source_conversation` ID is present while the source remains visible. Delivery uses no recipient model call. Existing tasks continue independently. Hosts display the source and treat the body as content from another room. The user can continue in the recipient conversation with a new `submit`.

## Resuming history and events

| What to read | How to resume |
| --- | --- |
| Visible tasks in one conversation | `page = await runtime.history(ctx, limit=20)` returns each page in creation order, oldest first. Pass `before=page["next_before"]` for an earlier page. A `None` cursor marks the end. Page size ranges from 1 to 100. |
| Events for one task | Open `task = runtime.task(ctx, task_id)`. Page with `await task.events(after=n)` or subscribe with `async for event in task.stream(after=n)`. Save the last `event["sequence"]` to reconnect. |

History cursors belong to their original tenant, subject, conversation, and agent. For a new turn, pass `before=current_task_id` to read the preceding visible turns. The host chooses which ones to give the model. Tasks submitted while paging backward appear on a fresh first page. An event subscription reads persisted events through the terminal snapshot's cursor. To see a receipt from an older version that arrives later, read after your last sequence again.

## Errors and limits

`NotFound` means the record is outside the supplied context or does not exist. `Conflict` means a command ID or goal version conflicts with persisted state. Both extend `LunimaError`. Inspect task state, `problem`, and pending receipts for model and tool outcomes. After restarting the host, reopen the runtime to read a task or reconcile an outstanding operation.

A tool can publish progress for its current version with `await call.progress(text)`. A `False` return value means the operation has lost permission to publish. The maximum size of one message exchanged with the native process is 8 MiB. For larger artifacts, store a reference in the tool receipt. [Extensions and receipts](extensions.md)
