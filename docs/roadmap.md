# Roadmap

English · [简体中文](roadmap.zh-CN.md)

The first usable kernel must finish a task that gets interrupted and run independent work across conversations. Each milestone should produce a working demonstration or an artifact that the maintainer can inspect before deciding what to build next.

## Current capabilities and next steps

Core serves hosts such as desktop apps and websites. The host chooses how requests arrive, how many service instances to deploy, and where to route traffic. Core defines what happens when several callers submit or control tasks concurrently and advances work within the execution slots the host assigns. Customer support on the blog is one host that can exercise this contract.

| Capability | What you can verify today | Next deliverable and acceptance criteria |
| --- | --- | --- |
| Models and system instructions | The SDK resolves trusted instructions per identity. A host selects its model and persona, and a model can revise its plan from tool receipts. | Give interchangeable model providers the same tasks and compare which tools they call, the evidence they use, and when they stop. |
| Pluggable capabilities | Rust hosts register independent providers. Python hosts discover packaged providers through entry points. Host tests disable, remove and replace one provider while a second remains usable, then recover a lost receipt using the original operation ID. MCP adapters are optional. | Give a new provider author one reusable conformance suite. Run it against both stores and check discovery, revocation during approval, cancellation during dispatch, and receipt lookup after restart. |
| Human decisions and execution boundaries | Each grant names a tool and a resource. Approval policies are stored per tenant and user. An approval covers one action. Changing the goal invalidates the old approval. An uncertain result can be reconciled against the original operation. | Gather pending actions for review and show the basis for each authorization. Configure budgets, deadlines, and call limits per identity. Verify how a long task pauses when it reaches a limit and how it resumes. |
| Timers and incoming events | One-time follow-ups and private checks are durable. A host can calculate a future deadline or submit a task with a source-qualified event ID as the command ID. Core resumes tasks on an authorized reply, approval, or collaborator result. | Recurring calendar rules, a durable wait-until step within an existing task, and declarative routing from external events to agents remain open. Event sources and subscriber identities belong to the host. |
| Planning and execution | Versioned plans record steps, dependencies, and evidence. The model chooses the next tool action or delegates parallel tasks, then revises the plan using their receipts. | The current plan describes progress and dependencies. A general graph executor that automatically dispatches each runnable node would require node-level execution and recovery semantics. |
| Conversation and initiative | Ordinary follow-up instructions amend the active task. The host binds explicit goal changes, cancellations, and delivery decisions to the relevant version. Private checks and proactive messages have durable execution paths. | Test ambiguous instructions in several natural phrasings. Continuing follow-up across conversations needs explicit topics of interest, notification frequency, quiet hours, and a way to withdraw permission. |
| Concurrency and recovery | A rolling workload checks bounded execution, in-flight steering, cancellation, late receipts, and recovery after the host exits with writes in flight. The SQLite and PostgreSQL runs report queue and control latency distributions. | Locate the long tail between accepting a task and dispatching its first tool. Compare worker occupancy, model waits, and database work before changing the scheduler. |
| Observability | Rust and Python callers can read task events from a cursor. Event kind, timestamp, version, and operation ID relate progress to late receipts. | Expose backlog, in-flight work, and wait time to the host. These measurements should help size the slot pool, diagnose starvation, and locate time spent waiting for external services. |
| Evaluation and release | Deterministic models and real databases exercise the state machine. An offline behavioral evaluation accepts interchangeable models and records the dataset version, per-case scores, and timeouts. | Establish quality baselines for actual models. Assess multi-turn collaboration, evidence, when the agent asks a question, and whether a proactive message is welcome. Record the model version, configuration, and reviewer disagreements before setting release criteria. |

**Core now has a repeatable sustained-concurrency baseline.** It runs the same mixed tasks at several client windows, checks their actual deliveries, then replaces a host that exited before its external writes could return receipts. Use the results to investigate where first-dispatch time is spent as the backlog grows. Timing the host-visible queue, the persisted dispatch, and the control receipt separately gives the next optimization a measurable target. [Workload and results](coordination.md#measuring-sustained-concurrency) · [Concurrency contracts](../sdk/python/tests/test_runtime.py) · [Checkpoint test](../scripts/test-host-checkpoint.py)

The host owns its HTTP framework, admission limits, process routing, and horizontal scaling. It can route tasks from several entry points to one Lunima scheduler per database and size the worker pool from measured load. Products own plugin selection, platform credentials, user interfaces and release timing. A working product integration can serve as an acceptance fixture for a general Core or SDK contract. [Host contract](adr/0004-host-extensions.md) · [Policies](../sdk/python/docs/policies.md) · [Observability](../sdk/python/docs/observability.md) · [Behavioral evaluation](../sdk/python/docs/evaluation.md)

## Milestones and acceptance criteria

| Milestone | Deliverable | Evidence for moving on |
| --- | --- | --- |
| Project definition | Product scope, responsibility boundaries, a first task, and a technical proposal | Using the same materials, maintainers can judge the result and reproduce the point where the user changes the request. [First task](first-workflow.md) · [Technical proposal](adr/0001-local-runtime.md) |
| First working implementation | Rust kernel, local persistence, a minimal client, and two host tools | After submitting a task and reconnecting, the client can open the same comparison draft and verify its sources and conclusions. |
| Asynchronous execution and recovery | Goal revision, cancellation, waiting for approval, executor restart, and reconciliation of tool receipts | Fixed responses reproduce each single-task failure case. A reviewer can establish the order of control commands and actions already in flight. |
| Parallel work, autonomous coordination, and multiple conversations | Bounded concurrency, step dependencies, replanning, and the ability to initiate, receive, correlate, and recover messages | Two tool calls actually overlap. One task can finish while another waits. Priority changes take effect, and messages reach the correct recipient after recovery. This milestone is required for the first usable kernel. [Coordination scenarios](coordination.md) |
| Validation with users and hosts | Try a second real setting and observe when the agent follows up, when it challenges a request, and whether people want to keep working with it | Assess factual support, consistency of judgment, how often contact is unwelcome, and whether users can correct the agent. [Product scenarios](coordination.md#evaluating-agent-judgment-and-personality) |
| First release | Installable kernel and minimal client, example host, and storage upgrade and recovery instructions | Install in a clean environment, upgrade with existing tasks, recover them, and continue execution. A reviewer can reproduce the scenarios and measurements for that release. |

## First work item

**Submit a local task, close the client, and reopen it to retrieve a draft with sources.** The first implementation needs the Rust kernel and local executor, a client that submits and inspects tasks, one SQLite file, and a sample host. Keep the project small enough to demonstrate this workflow end to end.

1. Implement the fixed inputs and initial request as a fixture. Read the materials through tools. Let a deterministic model select actions and produce a result, and have the draft tool save an actual file. The fixture owns the pricing and offline-use details. [Fixed inputs and expected results](first-workflow.md#fixed-inputs-and-expected-results)
2. Start the executor in a temporary working directory. The client receives a task ID and exits while the executor continues. Start the client again and use the same ID to inspect the status, events, and draft location.
3. Repeat in a fresh temporary directory. Check both prices, the conclusion about offline use, and the remaining uncertainty about Plan B in the saved artifact. Open the relevant sources. Record the verified start, submit, reconnect, and verification commands and the artifact location in the project README. That completes the work item.

Windows Desktop uses a configured model API to verify overlapping calls, goal changes, questions, collaboration, and follow-ups. The original document comparison remains available through the developer CLI to check historical artifacts and operation receipts. SQLite and PostgreSQL run the same recipient-authorization, out-of-order reply, and restart scenarios.

### Smaller acceptance tests

| Test | Result that can be demonstrated on its own |
| --- | --- |
| One-time follow-up, verified on SQLite and PostgreSQL | Stop the executor before the scheduled time and restart it after the deadline. The original conversation gets one task. Concurrent redelivery returns that task. Redelivery after an early cancellation returns the cancelled state. The runtime can accept another due follow-up while tool slots are busy. Products can add event sources such as idle time or an incoming channel message as their use cases require. [Process and storage tests](../crates/lunima-core/tests/follow_ups.rs) |
| Mid-task changes and cancellation | Pause before writing. Accept a new goal and deliver only the offline comparison. Cancelling at the same point leaves the workspace without a draft. |
| Restart and duplicate delivery | Resubmitting the same command returns the original task. After a lost write response the original draft can be located. Exercise both a reconcilable operation and an outcome that requires review. |
| Human decisions and follow-up questions | A proposed shared write shows its scope. Rejection or a destination change prevents an old approval from authorizing the write. A question after completion can still cite Plan B’s source. |
| Multiple tasks and conversations | Regressions cover overlap and cancellation, cross-conversation questions, priority changes, and reconnection. Verify business-level conflicts over shared resources in a host that uses them. [Local acceptance tests](coordination.md#local-acceptance-tests) |
| First baseline with a real model | Review the same materials manually. Record time to first read, end-to-end duration, and model cost. Use the measurements to choose the next optimization. |

## First long-term memory scenario

Core and the local host support explicit, topic-scoped memory. Core uses a deterministic model to verify saving, cross-conversation retrieval, correction, forgetting, and isolation by source. The product trial starts with a job-search preference. In a private chat the user says `记住，找远程工作时我优先看亚洲时区` (“Remember that I prefer Asian time zones when searching for remote work”). After a restart, give Lunima two otherwise equivalent jobs in different time zones in a new conversation. It should recommend the Asian time zone, and the user should be able to inspect the source of the preference. Correct it to a preference for European time zones and check that the next conversation changes its recommendation. After deletion, inspect the context sent to the model in a new conversation and confirm that the entry is gone.

The proposed first version saves preferences the user explicitly asks it to remember. The agent can propose an inferred preference for the user to confirm before using it long term. Whether users can enable automatic memory for particular topics remains a product decision.

Run the same tests on SQLite and PostgreSQL. Check the source message, update and deletion, and scope of retrieval. Other topics, other users, and collaborators without a grant must not receive the preference. A host still checks tool and follow-up permissions before searching for jobs or sending a reminder.

## When to add capabilities

- Start a proactive-messaging trial with a public repository the user explicitly follows. Record the grant, the upstream change, what the agent verified, and whether it warranted a notification. [Runtime plans, memory, and silent checks](adr/0003-agent-runtime.md)
- Evaluate retrieval against actual omissions from old records or documents before choosing full-text search, vector search, or an agent-maintained document index.
- If traces show long tasks displacing short ones, compare scheduling policies in a single runtime. Measure the effect of fairness on wait time and throughput.
- Test general capabilities across host implementations. Rust and Python hosts should be able to combine independent tool providers, apply grants and dispatch in the same order, and reconcile with the original operation ID after restart. The next kernel performance tests vary model latency, tool latency, and slot counts, and measure ready-queue wait time, control acknowledgements, and recovery cost. Web, desktop, and device hosts can test their own workflows against the same contract. [Host extension contract](adr/0004-host-extensions.md) · [Python SDK](../sdk/python/README.md)
- When a task must run on time while the user’s computer is off, the host that needs the guarantee chooses an always-on execution environment and verifies deployment, routing, and takeover.

Work proceeds in small changes that can be demonstrated. Record decisions that affect task semantics, authorization boundaries, or state compatibility in a short ADR with the rationale and conditions for revisiting it. Update the roadmap as acceptance tests and field trials produce evidence.
