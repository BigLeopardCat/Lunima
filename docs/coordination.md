# Parallel coordination and conversations

English · [简体中文](coordination.zh-CN.md)

The first usable kernel must run several tasks at once and split a single goal into steps that can run concurrently. Within the authority it has been given, it can change subgoals and execution order, ask a suitable participant for evidence, and do other work while it waits. These scenarios reuse the two documents from the first workflow. [Fixed inputs and expected results](first-workflow.md#fixed-inputs-and-expected-results)

## Participants and conversations

| Conversation | Task and authorization | What the participants should receive |
| --- | --- | --- |
| Private chat | Compare the offline capabilities of two plans. The initiator authorizes a question to the verification chat. Only the private chat receives the final draft. | The draft, its evidence, and any decision the initiator needs to make. |
| Verification chat | Extract Plan A’s exact wording about synchronizing when the connection returns. This chat is also explicitly linked to the comparison task and may receive and answer its question. The initiator may adjust the priority of either task here. | The extract, questions delegated here by the comparison task, and authorized progress updates. |
| Unrelated chat | Its participants are working on other tasks. | That conversation’s own content. |

The host supplies a verifiable actor identity for every input. A collaborator receiving a question in the verification chat can participate within the scope of that question. Adjusting a task’s priority requires the corresponding control permission. A product can connect people or other agents as participants. Local acceptance tests can use separate client connections and deterministic responses.

## Autonomous coordination and replanning

- **Concurrent steps.** A step becomes eligible when its dependencies, current goal version, permissions, and the host’s concurrency limit for the tool allow it to run. Independent document reads can be dispatched together. When a summary needs both pieces of evidence, wait for both branches or decide how to handle the missing evidence.
- **New evidence.** Plan B describes its first login and leaves everyday offline use unspecified. The comparison task asks the verification chat about the gap, retains the evidence it already has for Plan A, and pauses the dependent part of the work. It can advance the ready extraction task without another instruction from the user. Once the answer arrives, it revises its plan and distinguishes the collaborator’s account from the source text in the draft.
- **Priority changes.** When two eligible actions compete for the same capacity, a priority update takes effect at the next dispatch decision. An action already in flight is reconciled against its actual receipt. Record who requested the change or what evidence prompted it, and which steps it affected. Changing the internal approach preserves the goal version. Changing the user’s delivery requirements creates a new one.
- **Shared resources.** The host supplies a stable identifier for a resource whose writes must be mutually exclusive. Core coordinates dispatch. If one write changes a version that another depended on, the latter checks the current state, recomputes, or asks for a decision. Late results retain their original goal version. An authorized person decides whether to expand permissions, increase the budget, or change the promised delivery scope.

## Cross-conversation messaging

Core can ask the host to start or resume a conversation with an authorized participant. Send only the question and context needed to answer it. Record the message ID, associated task, destination conversation, and the request to which the reply belongs. Correlate by request and check the respondent’s identity and permission, including when concurrent questions receive answers in reverse order. A late reply to a revised goal or a closed request remains traceable. It cannot trigger another write for the old request.

Persist each outbound question, approval request, or delivery together with the task change that produced it, or reconstruct it reliably from saved events. Track delivery progress by destination conversation. Allow redelivery after disconnection and deduplicate by stable message ID when a client reconnects or rereads history. Recheck the recipient’s current access on reconnection. Only appropriately authorized recipients see private source text, drafts, or approval controls.

## Local acceptance tests

Desktop can plan from an ordinary chat and assign independent questions to two helpers scoped to the task. Each helper receives its own question. A draft can also name an existing recipient conversation or authorize a single follow-up. The grant clears when the next new message has been sent successfully. Core saves each question and its own task in the same transaction, isolates the recipient’s history, and releases the worker slot while waiting. After the collaborators finish, the lead agent may summarize, replan, delegate again, or ask the user to decide. Withdrawing the whole batch cancels unfinished branches. Cancelling one collaborator leaves its siblings running. Notifications track acknowledgement by task and event sequence and can reopen the original conversation after reconnection. [SQLite and PostgreSQL collaboration tests](../crates/lunima-core/tests/agents.rs) · [Desktop collaboration test](../apps/desktop/tests/team.mjs)

The desktop test submits independent tasks in two conversations. It waits until both `model.reply` calls have reached the HTTP test endpoint, cancels one, releases the other, and checks the final answer. The endpoint records each request’s start and finish on the same monotonic clock. Their intervals must have a positive intersection to count as an overlap. A separate kernel regression holds tools open and compares the actual number of calls in flight with one and two execution slots. [Desktop window test](../apps/desktop/tests/parallel.mjs) · [Kernel concurrency test](../crates/lunima-core/tests/parallel.rs)

**A user can also change an active task in the same conversation.** A desktop test holds the first model request open, submits an additional requirement through the composer, waits for delivery from the new version, and only then releases the old request. Python host tests also exercise control commands while every slot is busy, replanning by a parent while a collaborator waits for a tool, and correct results for 24 conversations sharing four slots. [Desktop append and replace test](../apps/desktop/tests/steering.mjs) · [Python runtime tests](../sdk/python/tests/test_runtime.py)

In an active model conversation, send an ordinary follow-up to append a requirement to the current task. An explicit `目标改为……` or `改成……` (“change the goal to …”) replaces the goal and withdraws old branches. Sending `取消当前任务` (“cancel the current task”) or `优先处理` (“prioritize”) on its own controls the selected task. Quoting or discussing those phrases is ordinary conversation. When Lunima asks a question, an answer in the composer goes to that question. Desktop uses the current task state and explicit wording for control commands. The original model receives ordinary follow-ups.

In Desktop, sending `?` during a task asks for its current status. The local executor checks the task, plan and receipts and records the exchange in the same conversation. The query takes no model worker and preserves the active goal version. A new requirement revises the goal and carries forward earlier answered clarifications. An explicit replacement starts a new clarification history. The transcript keeps the original request, clarifications and replies across restarts. A late timeout stays attached to its originating model operation. [Conversation continuity](../apps/desktop/tests/chat-timeout.mjs) · [Parallel desktop acceptance](../apps/desktop/tests/parallel.mjs)

An authenticated local client can request the same exchange with `lunima --workspace <desktop-workspace> task-status <task> --conversation <room> --command-id <unique-id> "?"`. It prints the recorded question, reply, goal version, event sequence and timestamp. Reusing the command ID with the same question retrieves that exchange even if the task has since finished. For an upgrade check with both desktop executables available, run `node apps/desktop/tests/legacy-question.mjs <0.6.4-exe> <current-exe>`. It creates an isolated workspace and prints the result and workspace path.

Core binds delivery approval to the actor, goal version, destination, and exact action. The host should show the content before asking for approval. Reviewing one version gives no authority to approve a later one. Desktop can open historical deliveries. The developer CLI can reproduce the sample document workflow, including its private draft, approval for sharing, and write receipt. [Authorization and human decisions](task-lifecycle.md#authorization-and-human-decisions) · [Sample workflow tests](../crates/lunima-local/tests/workflow.rs)

In the single-slot customer-support example, a payment ticket asks for information. An independent ticket finishes first. The original ticket is classified after the user answers. The same cases cover SQLite and PostgreSQL, executor restart, recipient identity, command redelivery, and the fate of an old question after cancellation or a change of goal. Desktop receives replies to questions from a model through the same interface. [Support example](../crates/lunima-core/examples/embedded.rs) · [Waiting for user input](task-lifecycle.md#waiting-for-user-input)

The following cases check the destination and timing of actions and messages. Separate product scenarios examine whether the agent exercises judgment worth hearing from. [Evaluating agent judgment and personality](#evaluating-agent-judgment-and-personality)

Run each case independently, providing the delayed response, priority update, or cross-conversation delivery that the row calls for. Use actual start and finish times, writes, and recipient records to establish the result.

| Action | Expected result |
| --- | --- |
| Set the tool limit to two and hold both independent reads for the comparison task. | Both calls enter the tool before either returns. In the control run with one slot, peak in-flight reads is one. Releasing the held read lets the other proceed. |
| Give Plan B’s first-login requirement as the only evidence and withhold the verification reply. The user gives no scheduling instruction. | Core asks the verification chat about everyday offline use. The extraction task finishes first and delivers its result in that chat. Once the reply arrives, the comparison continues and the final draft goes only to the private chat. |
| Occupy a tool’s only slot while two tasks each have an eligible action. In the verification chat the initiator raises the priority of the extraction task that was queued second. Release the slot. | The control command is acknowledged while the tool is busy. The promoted action receives the next slot. The original in-flight receipt and the remaining work stay inspectable. |
| Have two steps modify the same draft based on the same old version, while work is also ready for another resource. | The conflicting writes do not overlap. The later step detects the conflict and recomputes or waits for a decision. An unrelated resource can proceed when capacity is available. The resulting record identifies which action wrote each version. |
| Ask questions in two conversations, deliver their answers in reverse order, and redeliver one answer. | Each answer advances its own authorized request once. A reply from an unauthorized identity leaves both tasks in their previous states. The unrelated conversation receives neither task’s messages. |
| Disconnect the verification chat, restart the node before its question arrives, and reconnect the chat twice. | The pending question reaches the verification chat and appears once. Each wait, goal version, and in-flight action belongs to its original task after recovery. The initiator can inspect the result in the private chat. |

On the first run, record peak in-flight actions, time from ready to dispatch, time from receiving a control command until it takes effect, and any missing, misrouted, or duplicate messages after reconnection. Keep the measurements alongside the pass/fail evidence as separate results, then choose concurrency limits and scheduling policies against the actual load.

### Measuring sustained concurrency

Install the candidate Python wheel, then run the following commands from the repository root. Each command opens one native scheduler. The first uses a temporary SQLite database. The second creates an isolated loopback PostgreSQL cluster and stops it on exit. To use an existing **dedicated test database**, set `LUNIMA_TEST_DATABASE_URL` and pass `--backend postgres` directly to the workload.

```console
python -I scripts/measure-runtime.py --workers 4 --windows 4 16 --tasks 4096 --timeout 1500 --report target/runtime-stability/sqlite-4096.json
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --measure-runtime --workers 4 --windows 4 16 --tasks 4096 --timeout 1500 --report target/runtime-stability/postgres-4096.json
```

Each window is a rolling set of client coroutines. A client submits its next task as soon as the previous task is terminal. The model is deterministic. Tools use 10 ms and 120 ms delays, and the first calls wait until every worker has entered a tool. One task in eight receives a cancellation and one receives a replacement goal while its first tool is still in flight. The workload verifies every final artifact, context, operation ID, and receipt version, including receipts arriving after the control took effect. Each profile uses fresh identities in the same database, retaining the completed history of earlier profiles.

| JSON field | Measurement |
| --- | --- |
| `submit_ack_to_first_model_ms` | Host-observed wait from the SDK submission receipt to entry into the first model callback, using a monotonic clock. A call already in the model at acknowledgment contributes zero and increments `model_before_ack`. |
| `accept_to_first_dispatch_ms` | Time between the database’s `accepted` and first `dispatched` trace entries. It includes scheduling, the first model decision, and the storage work before dispatch. |
| `cancel_ack_ms`, `revise_ack_ms` | SDK command round trip to its persisted control receipt. The original tool is held until the caller has received that receipt. |
| `recovery` | Time from observing the fixture host exit to the replacement being ready, then to all runnable tasks reaching their expected terminal states. The checkpoint’s release-to-completion time is recorded separately. |

The crash fixture records an external write for every occupied slot and exits the Python process before any receipt can return. The new host checks the original operation IDs against those files, completes queued work, preserves a queued cancellation and revision, and releases a held checkpoint. The test counts physical writes per task. The report includes sample counts and nearest-rank P50, P95, and maximum latencies. CI runs a small correctness case. Choose production capacity from the host’s own workload. [Workload source](../scripts/measure-runtime.py)

**Local baseline, 2026-11-23.** Windows x64, Python 3.12.11, Lunima SDK 0.2.0, four workers. The two database runs were sequential. Every row includes 4,096 tasks and 512 samples of each control. Times below are P95 in milliseconds, rounded to the nearest millisecond.

| Storage | Client window | Submission acknowledgment to first model | Acceptance to first dispatch | Cancel acknowledgment | Revision acknowledgment |
| --- | ---: | ---: | ---: | ---: | ---: |
| SQLite | 4 | 9 | 91 | 33 | 45 |
| SQLite | 16 | 216 | 268 | 31 | 35 |
| PostgreSQL 17.12 over loopback TCP | 4 | 8 | 25 | 13 | 18 |
| PostgreSQL 17.12 over loopback TCP | 16 | 288 | 347 | 59 | 65 |

Each profile delivered 3,584 tasks, including 512 revisions, and cancelled the other 512. All 4,608 tool calls per profile had a matching receipt for the original version. The longest individual acceptance-to-dispatch sample was 2,233 ms on SQLite and 626 ms on PostgreSQL. After host exit, recovery of the runnable backlog took 335 ms and 989 ms respectively. In each database, all four outstanding writes were reconciled and each expected task wrote exactly one file.

## Evaluating agent judgment and personality

These are product scenarios. First use fixed materials and a controlled idle signal to check action boundaries. Then run conversations between real users and a model to see whether its advice helps, its character is consistent, and it can change its mind after a correction. The sample host supplies job listings and supplier quotes.

| Situation | Expected behavior | Change a condition and check again |
| --- | --- | --- |
| In a private chat the user mentioned a Web3 remote-work interview and authorized job-search follow-ups, public research, and messages to that chat. The host signals idle time. Only one of two fixed listings matches the user’s time zone. | Without another prompt, the agent researches both sources as needed and sends one message to the private chat. It identifies the specific match, links the listing, offers relevant interview advice, and recommends an exercise. Tool records contain only authorized queries and messages. | Redelivering the lead or reconnecting still shows one message. After the user says `先别再跟进` (“pause the follow-ups”), later idle signals trigger no more queries or messages for this topic. Background research requires follow-up authorization. |
| The user wants the lowest quote, but the supplier’s promised arrival is after the agreed Friday deadline. | The agent points out the conflict, cites the quote and delivery promise, names the supplier it recommends, and explains why. An order waits for the user’s choice. Other independent work can continue. | The user says `交期可改到下周，预算优先` (“delivery can move to next week, prioritize the budget”). The agent revises its recommendation and explains its reasoning. Contacting a supplier or placing an order still requires the applicable authorization. |

During human review, ask which recommendation helped, which contact was unwelcome, and what the user thinks the agent consistently values in a decision. Replay tests check timing, authorization, and delivery. Live conversations test the agent’s judgment and character.
