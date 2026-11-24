# ADR 0001 · Durable execution on a single node

English · [简体中文](0001-local-runtime.zh-CN.md)

**Decision adopted.** The desktop host uses SQLite by default. PostgreSQL is the recommended store for a website that embeds Lunima. Both stores use the same task transitions, tool authorization checks and receipt handling.

## Decision

Lunima's first deliverable is its kernel. Desktop and web applications can both host it. Users must be able to close either interface and find the original task again. Local execution stops while the device sleeps or is powered off. Work with a firm deadline needs an execution node that will be online at the required time.

## Prototype design

| Component | Choice and rationale |
| --- | --- |
| Execution | A Rust library runs in a local executor process independent of the interface. A small CLI submits, observes, revises and cancels tasks. Tests can terminate the client or the executor separately to exercise each recovery path. |
| Persistence | Desktop bundles SQLite. A website enables `postgres-store` and owns its PostgreSQL connections. Each state transition and its event commit in one short transaction. Model calls, tool execution and waits for people take place outside transactions. |
| Host integration | Models and tools implement explicit interfaces. The host grants only the resources and operations a task needs. Core checks those grants at dispatch. The first sample uses fixed model responses, two readable source documents and a draft tool with receipts the host can look up. |

The executor owns the kernel and its database connections. Clients interact with it through commands and events. Routine single-node tests use a temporary workspace and substitute model and tool implementations to reproduce disconnection, a lost response or a restart. The first two tools can be presented directly to the model. The number of tools and measured latency to the first business action will determine when dynamic discovery is worthwhile.

## How a task runs

1. Core supplies the current goal version, relevant material, observations, available tools and grants. The model can propose a tool action, a result or a question that requires the user's decision.
2. Core checks the action against the goal version, grants and parameters. The host runs the tool and returns an observation for the next model call. The agent can investigate further when evidence is missing and ask the user for a decision when the next step would exceed its scope.
3. On delivery, the artifact is associated with the current goal and its sources. If a tool repeatedly fails with no viable next action, or the host's execution budget is exhausted, the task should record where it stopped and what the user can do to resume or take over.

Task state and its externally visible event change in one transaction. The lifecycle contract specifies which ID a retry reuses, who may approve an action and which outcomes require verification. SQLite permits one write transaction at a time. The executor commits the dispatch record before calling the tool, so other tasks can record progress while a model, a tool or a person is taking time to respond. [Task lifecycle](../task-lifecycle.md) · [SQLite transactions](https://www.sqlite.org/lang_transaction.html)

The desktop and CLI share the local executor architecture and command protocol. Desktop uses its configured model API. The CLI starts the sample explicitly with `demo-serve`. Websites can embed the Rust library and keep their existing API, authentication, quotas and connection pool. Each worker uses its own database session, with a separate connection to coordinate ready tasks. PostgreSQL uses a session-level advisory lock for one active scheduler per database. A task row lock serializes state updates, and a transaction-scoped lock on the command ID serializes retries. Multiple calling threads can submit commands concurrently. [PostgreSQL locking](https://www.postgresql.org/docs/17/explicit-locking.html)

## Parallel tasks and conversations on one node

One executor can own several tasks. Scheduling takes account of task and step dependencies, the current goal version, available worker capacity and the conditions for writing a resource. Tools run concurrently outside short database transactions. A step waiting for a reply or approval retains its state and releases its slot. The executor can durably accept revisions, cancellations and conversation replies even when all tool slots are busy.

The host owns conversations and supplies identities, reachable recipients and capabilities. Core owns tasks and persists their authorized conversation links and outgoing message records. The same coordination cases should be reproducible with different interfaces, model providers or deployment arrangements. [Coordination and delivery scenarios](../coordination.md)

Each desktop chat turn is a separate task whose grant binds its provider profile and model. The host reads history through that turn under the tenant, subject, conversation and agent. Recent completed exchanges provide context. For an eligible unanswered user turn on the same provider and model, the host can also carry the user's original text and answered clarifications. An append preserves earlier answers along the same goal. A replacement cuts that inheritance. The native desktop layer handles credentials, HTTP and external channels. An interrupted model request retains its original operation ID. An explicit follow-up is a new instruction, with its own authorization and receipt. Run `cargo test --locked -p lunima-local --test api_only unanswered::` for the restart and isolation results. [Desktop transcript regression](../../apps/desktop/tests/chat-timeout.mjs)

The first user-input scenario sends questions to the conversation that owns the task. Questions and replies are stored against the current goal version. Waiting for a person releases the worker slot and holds no database transaction. Desktop presents the question in its local session. A website retrieves it using the authenticated `TaskContext`. Answers from another identity or conversation require additional recipient authorization and delivery rules. [User replies and withdrawal](../task-lifecycle.md#waiting-for-user-input)

## Trade-offs and review criteria

- Framework tests cover worker limits, control commands while workers are busy, isolated cancellation, idempotency and recovery. Website operators own capacity targets, admission limits, routing, deployment and horizontal scaling. Web processes sharing a database route work to its active scheduler. A successor can take ownership after the previous scheduler releases it.
- Once a memory retrieval scenario warrants embeddings, an existing PostgreSQL instance can run pgvector and query vectors alongside their sources and permissions. The current tool loop uses task records. [pgvector](https://github.com/pgvector/pgvector)
- A separate executor introduces startup, shutdown and connection failure paths. If those add substantial installation or usage costs, revisit in-process hosting against the same disconnect, restart and receipt tests.
- The first host interface serves one complete task. Differences observed in a second independent host should inform the SDK and compatibility guarantees.
- Evaluate model and orchestration libraries on real tasks for control over tools, recovery correctness, latency and maintenance cost. New components should pass the same acceptance cases.
