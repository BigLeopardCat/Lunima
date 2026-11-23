# Task lifecycle

English · [简体中文](task-lifecycle.zh-CN.md)

These contracts define the behavior the first prototype must demonstrate. Implementations choose their own command spelling, transport format and database schema.

## Submitting, observing and continuing a task

- **Submission.** The client generates a stable command ID for a user instruction. Core returns a receipt only after durably recording the task and instruction. When the same host and user retry the same ID and content, they receive the original result if they still have access. Different content under the same ID produces a conflict and preserves the original result. A lost initial response can therefore be recovered with the same task ID.
- **Observation.** A task read returns the current goal version, state, deliverable or outstanding work, and an event cursor from the same snapshot. The client can read subsequent task events after that cursor and deduplicate them by their per-task sequence number. It must be possible to recover changes committed between reading a snapshot and starting a subscription.
- **Continuing the conversation.** Within the original task, the user can review requirements, evidence and artifacts. A follow-up question asking for an explanation may use the existing material after completion. A request to produce or revise an artifact starts a linked task with its own authorization and receipts. The delivered version remains available.

A task can be associated with several authorized conversations, and a conversation can contain several tasks. Each task has one authoritative goal version and set of tool receipts. Routing messages to different recipients follows the conversation delivery contract. [Cross-conversation messaging](coordination.md#cross-conversation-messaging)

Task states are `accepted`, `running`, `waiting`, `completed`, `failed` and `cancelled`. A waiting task identifies the reason and an available next action, such as confirming a shared destination or checking whether a write occurred. Success requires a real artifact for the current goal version. After process exit, the task resumes from its durable state.

The default completion policy requires the artifact to match a tool receipt from the current version. Hosts can register repeatable policies, for example to validate an answer synthesized from several observations. Users can still revise or cancel a task while its policy runs. Core commits a result only for the version that remains current. All plan steps must be complete when a plan exists. Required external delivery needs approval and a receipt from the original operation. [Host extension contracts](adr/0004-host-extensions.md)

A web host passes its verified tenant, subject, conversation and agent as `TaskContext`. Context-aware APIs require the task to match this scope and deduplicate command IDs within it. Concurrent tasks have independent operation IDs and event sequences. Once cancellation commits, new tool dispatch stops. In-flight calls can return. Their late receipts are recorded in the original task's operation history and cannot advance the cancelled task to a new deliverable.

### Execution limits

A host may set a task-wide maximum number of distinct tool operations and an absolute UTC deadline for new model calls and tool dispatches. Core checks the tool budget in the transaction that records dispatch. A held task reports `execution_limit`, releases its worker, and can be cancelled or steered. Limits and spent operations survive a restart or goal change. A host update can restore admission. Receipt reconciliation remains available for in-flight work. [Timing, limits and recovery](../sdk/python/docs/observability.md#limit-new-work-for-a-task)

### One-time follow-ups

With user authorization, the host calls `schedule_follow_up` with the authenticated `TaskContext`, event source, stable event ID, UTC deadline in Unix milliseconds, goal and tool grants. Successful registration returns `Scheduled`. The tenant, subject, conversation, agent, source and event ID together identify the occurrence. Retrying the same definition returns the current receipt. Changing the time, goal or grants under the same ID produces a conflict.

The runtime checks the database clock for due occurrences and catches up on overdue registrations at startup. The host can also call `deliver_follow_up` using the original identity. Early delivery still returns `Scheduled`. Once due, one transaction creates a task in the original conversation, preserves the original grants, records `follow_up_fired` and updates the receipt to `Fired { task }`. Concurrent database sessions delivering the same event all obtain the same task ID. Models and tools enter normal task scheduling after the transaction commits. External tool effects are reconciled by operation ID and receipt.

Call `cancel_follow_up` to revoke a pending occurrence. If cancellation commits first, the receipt is `Cancelled` and persists through retries and restarts. If firing commits first, cancellation returns the ID of the task already created. The host can use ordinary task cancellation to stop further actions. Use `follow_up_status` for a read-only lookup. An in-process host can call `Scheduler::wake_follow_ups()` after registration or cancellation to have deadlines reread immediately. Submissions from other processes are also discovered automatically.

### Waiting until a deadline inside a task

Python models return `Decision.wait_until(key, due_at_ms)`, and Rust models return `Decision::WaitUntil`. The deadline uses UTC Unix milliseconds. Core stores the timer and releases the worker slot. Other conversations can continue with a single worker. A due timer resumes the original task, goal version, plan and observations. The next model step can read the elapsed entry in `timers`. Each key identifies one wait in a goal version.

The scheduler checks the database clock and current version while committing the wake-up. Restarting after the deadline records one `timer_elapsed` event. Cancellation and goal revision withdraw the old pending timer. A standalone scheduled follow-up creates its own task, whereas this decision continues a task already in progress. [Rust restart and steering tests](../crates/lunima-core/tests/follow_ups/task_timer.rs)

### Waiting for user input

The model can return `Decision::RequestInput(question)` to ask a question in the task's conversation. Core stores the question ID, goal version, waiting state and `input_requested` event in one transaction and releases the worker slot. After reconnecting, the host reads the current version's questions and answers from `input_requests` in the snapshot and merges repeated reads by question ID.

From the original conversation, the host calls `control_in_context` with `Control::Reply { request, text }`, the task ID, observed goal version and a stable command ID. Only the matching unanswered question accepts the reply. The reply, `input_replied` event and transition back to ready commit together. Retrying the same command returns the original receipt. The next model step can cite the reply. Tools retain their existing grants. Revision or cancellation withdraws outstanding questions and preserves the original question in event history.

## Goal revisions and commit order

The same conversation can submit `Control::Steer { mode, text }` while the task runs. Use `append` to add a requirement and retain active collaborators, or `replace` to change the goal and withdraw the original branches. The acknowledgment and new goal version commit together even when all worker slots are occupied. Chat history preserves the original goal and each subsequent instruction. The host uses `Host::can_overlap_revision` to declare model inference or reads that can safely overlap goal versions. Actions with external effects wait for the original receipt by default. [Steering an active task](adr/0003-agent-runtime.md#steering-an-active-task)

A revision carries the goal version observed by the client. Accepting it increments the version and preserves the original requirements and their effective order. If two interfaces revise the same version, the first commit takes effect. The second receives a conflict and the current version, so it can decide how to proceed. Replaying an already accepted command returns its original receipt.

Before granting dispatch to an action with external effects, Core rechecks the goal version, task state and current authorization, and records the operation ID and parameters in one local transaction. Its commit establishes the order between dispatch and a revision or cancellation. The actual tool call runs afterward.

| First commit | Later event | What the client should observe |
| --- | --- | --- |
| Goal revision | The old plan requests dispatch | Core discards that request and continues under the new goal. |
| Cancellation | A plan requests dispatch | New business actions stop. Known results remain available. |
| Dispatch authorization | Revision or cancellation | The action may already have happened. Show the old version it used and its actual receipt. An artifact from the old version cannot complete the new version. |
| Dispatch authorization with an uncertain result | Cancellation | The task can be shown as cancelled while the action still awaits verification. Its actual result can be added later. |

“Received” means the user's instruction has been durably accepted. “Effective” means control state has been updated and constrains subsequent dispatch. Both can happen in one local transaction. The tool's own receipt establishes whether the operation finished.

### Pre-dispatch checkpoint

At submission the host can use `pause_before` to name a tool. When that tool is first proposed for dispatch, Core stores the complete proposal, goal version, `waiting` state and `before_dispatch` event together. The worker slot is released while the tool has yet to start. The checkpoint can be released once for this task.

`revise`, `cancel` and `release` each carry the task ID, expected goal version and stable command ID. The control transaction looks up an earlier receipt first, then checks the current version before committing state, the event recording the decision and its receipt together. Reusing an ID with different content produces a conflict. Submission and control commands share the workspace's command-ID scope.

Revision increments the version and preserves historical receipts. The new version rereads its material. Release can reuse a saved proposal only if it still belongs to the current version. The dispatch transaction then checks state, version and grants once more. Cancellation leaves the goal version in place and stops further dispatch for this task. Actual results from already dispatched actions remain associated with their original operation IDs. The snapshot's `pending_receipts` can list outstanding IDs, versions and actions.

After restarting, a Python host reopens the task handle using the same database, identity and task ID. Read `task.snapshot()` for the wait reason and `task.plan_history(version)` for changes to that version's plan. When authorized to release the checkpoint, call `await task.release(version=seen_version, command_id=stable_id)`. The new process can dispatch the proposal saved for the original version even if the host has changed models. [Cross-process acceptance test](../scripts/test-host-checkpoint.py)

Executing models and tools occupy configured worker slots. Control requests take a separate path, so revisions and cancellations remain available with all slots busy. The public API supports resuming the current task and querying history. Custom state snapshots at arbitrary nodes and forks from historical versions remain future work. Dispatched actions use their operation IDs to look up external results. [External results and restarts](#external-results-and-restarts)

## Authorization and human decisions

The host defines accessible resources, permitted operations and the identities allowed to decide. Core can change the steps used to reach a goal. Before changing a private draft into a write to a shared destination, show where it would be written, what would be written and why a decision is needed. The tool execution boundary also checks host permissions.

Approval binds the task, goal version, action arguments, resource and deciding identity. Repeated confirmation produces a single decision. Changing the content or destination requires checking authorization again. Both the wait for confirmation and its outcome survive a restart. Refusal stops the proposed action. The user can still see completed progress and revise the task.

The local host establishes the required delivery destination for each version on submission or revision. When sharing is required, the private draft receipt establishes intermediate progress and completion needs the approved sharing receipt. Refusal keeps the private draft and waits for revision or cancellation. A task requesting only a private draft completes with that draft. Accepting an optional sharing proposal creates a separate linked task. Approval binds the proposal ID, version, exact content and destination. The workspace session represents the local user. Sharing is dispatched once under the proposal ID, and a restart reconciles it by original ID and content.

## External results and restarts

Each parallel branch retains its operation ID, the goal version it used and the resources it accessed. A combined deliverable includes only results still applicable to the current goal.

The same business action uses the same operation ID. The draft tool associates the ID and content with a retrievable artifact, so a retry can retrieve the same draft. The sample host derives a fixed draft path from the operation ID and can reconstruct its receipt from the complete file on disk. Different content under the same ID produces a conflict and preserves the original draft.

| Evidence available after restart | Next action |
| --- | --- |
| The tool has a success receipt and an artifact reference. | Associate the existing artifact and record the actual result. |
| The tool can establish that it did not run, or guarantees safe repetition with the original ID. | Recheck the current goal and grants. Reuse the original ID if the action is still required. Stop dispatch of an obsolete action. |
| The request timed out, the result is temporarily unavailable or cannot be reconciled, and the tool cannot guarantee idempotency. | Suspend the action and show that the result needs verification. Keep the operation ID, available evidence and access to manual review to avoid a duplicate write. |

Core transactions cannot roll back effects a tool has already produced in an external system. Process recovery and retries after network failures both require reconciliation. [Request IDs and safe retries](https://aws.amazon.com/builders-library/making-retries-safe-with-idempotent-APIs/)

If the user changes the request while an old-version write is in flight, the executor first records the new requirement and the original operation ID. After a restart, Core queries the host once for that ID. If the outcome is established, the new version can continue and the original write's result stays in its history. An unknown outcome suspends the action. The host can recheck when new evidence becomes available.

The local prototype queries original operations through the host's read-only `reconcile` method. Only an explicit guarantee of safe retries allows the scheduler to recheck the current version, state and grants and execute again under the original ID. When an artifact already exists, the host verifies its receipt and content before the observation and event are recorded together. If the evidence is insufficient, `show` lists the operation, version, parameters and evidence in `pending_receipts`.

An operator can run `recheck <task> --operation <operation>` whenever new information is available. Repeated identical evidence produces a single pending-verification event. The wait survives restart. Results discovered for cancelled or superseded actions remain with the original operation. The command only queries the tool for a receipt. A subsequent business write still requires scheduler dispatch.
