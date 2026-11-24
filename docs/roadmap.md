# Core and Python SDK roadmap

English · [简体中文](roadmap.zh-CN.md)

## Current capabilities and next steps

The embeddable alpha pairs Rust Core 0.5.0 with Python SDK 0.4.0. One scheduler owns a task database, and host-configured workers execute independent tasks concurrently. A host authenticates users, chooses grants and routes requests to that owner. SQLite and PostgreSQL support the same control and recovery contracts. [Host acceptance and reproduction](host-validation.md) · [Python API](../sdk/python/docs/api.md)

| Capability | Current behavior | Where to verify it |
| --- | --- | --- |
| Tool extension | Scoped discovery carries a JSON schema, effect and receipt description. The next model turn can repair an invalid field before a provider receives an operation. Rust, Python and MCP share the contract. | [Provider conformance](../sdk/python/docs/extensions.md#structured-arguments-and-receipts) |
| Durable execution | Tasks persist goal versions, plan revisions and evidence. A deadline inside a task frees the worker. Human replies, checkpoints, peer results and elapsed deadlines resume work. | [Task lifecycle](task-lifecycle.md) · [Coordination](coordination.md) |
| Observation and limits | Hosts can inspect slot occupancy and time from admission through worker entry, first model, dispatch and receipt. An operation budget or deadline holds one task while siblings continue. | [Observability](../sdk/python/docs/observability.md) |
| Memory and retrieval | Context budgets cover cited passages, authorized memories and conversation history. Conversation-scoped facts are private to the current conversation. Subject-scoped preferences can be recalled across conversations with a topic grant. Corrections and forgetting apply to subsequent recall. The optional PostgreSQL retriever supports full-text and vector indexes. | [Retrieval contract](../sdk/python/docs/retrieval.md) · [Evidence and memory replay](../sdk/python/docs/evidence.md) |
| Proactive contact | Hosts register a topic and contact policy. Core records the decision to publish or suppress a finding with its evidence, checks consent and handles quiet hours and duplicates. | [Contact policy and real-model evaluation](../sdk/python/docs/initiative.md) |

The earlier sustained workload used 4,096 tasks per profile on each store. With four workers and a rolling window of 16 clients, acceptance-to-first-dispatch P95 was 268 ms on SQLite and 347 ms on PostgreSQL over loopback. Each profile cancelled 512 and delivered 3,584 tasks. [Workload and commands](coordination.md#measuring-sustained-concurrency)

## Architecture boundaries

| Owner | Responsibility |
| --- | --- |
| Core | Own task and goal versions, scheduling, waits, scoped grants, approval binding, the dispatch transaction, operation IDs, receipts and recovery. Preserve the same observable task semantics on SQLite and PostgreSQL. |
| SDK and tool adapters | Expose the Core contracts in the host language. Register providers, describe operations, validate arguments, map protocol errors, and look up the outcome of an external call. An adapter maps provider-specific fields and transport using credentials supplied by the host. |
| Embedding application | Authenticate users, select the model and persona, bind trusted identities and resources, and choose what the agent may do proactively. The web backend owns HTTP ingress, admission, routing and horizontal scaling. A web deployment can use PostgreSQL directly. Desktop can use SQLite. |

A messaging integration illustrates both directions. An inbound message is an event the host maps to an authenticated conversation and a stable command ID. Reading history or sending a reply is a tool operation. An inbox query establishes which incoming messages were received. An outbound delivery claim requires a provider receipt or an explicit unknown outcome. In the desktop adapter, the model could see a list of fields yet miss their required nesting, and several different validation failures produced the same repair advice. Those are reproducible cases for the shared tool contract. Platform features and account setup belong to the integration. [Operation validation](../crates/lunima-qq-plugin/src/operations.rs) · [Planner feedback](../crates/lunima-local/src/team.rs) · [Host responsibilities](adr/0004-host-extensions.md)

## Next validation work

1. Evaluate general tool use against a versioned public benchmark with its original tasks and scorer. Record the model, tool protocol, runner, sample selection, successful calls and failures. Publish which part of the stack each run exercises. Use multi-turn task completion when comparing agents over an entire conversation. The frozen blog examples remain available for diagnosing retrieval regressions. Runtime guarantees such as replay, access control and crash recovery have their own deterministic tests. [Berkeley Function Calling Leaderboard](https://gorilla.cs.berkeley.edu/leaderboard.html) · [Inspect AI](https://inspect.aisi.org.uk/) · [τ-bench](https://github.com/sierra-research/tau2-bench)
2. Capture a naturally occurring provider rate limit under normal host traffic, including its retry advice if supplied. The four-request hosted sample confirmed cancellation, revision and sibling delivery during slow inference. Both stores passed a loopback HTTP 429 workload with bounded recovery. Keep the scheduling policy until a workload identifies starvation or delay the scheduler could avoid. [Model pressure measurements](../sdk/python/docs/observability.md#slow-model-calls-and-rate-limits)
3. Extend upgrade and receipt testing to longer soaks and additional providers. A host that needs scheduler failover must specify ownership transfer, stale-owner fencing and operational recovery before claiming that deployment mode. [Host acceptance](host-validation.md)

### Decisions to make before expanding scope

| Decision | Proposed default | What would justify revisiting it |
| --- | --- | --- |
| Who advances a plan? | Keep model-directed decisions and authorized parallel delegation. | A reproducible workflow needs named nodes that resume, retry and join independently across a crash. Specify node semantics before adding a graph API. |
| What may become long-term memory or trigger contact? | Save explicit preferences. Let the agent propose inferred interests and let the host capture the user's choice. Scope notification frequency and quiet hours to that choice. | A trial shows the user can inspect, correct, revoke and understand inferred preferences and their notifications. |
| Which retrieval store should a host use? | Keep SQLite and PostgreSQL as first-class runtime stores. Evaluate PostgreSQL with optional pgvector for web retrieval alongside a lexical baseline. | Measured recall, citation accuracy, isolation and latency justify a mandatory retrieval dependency for a particular host. |

## First long-term memory scenario

Desktop owners can save or forget a memory in chat and choose the scope of an agent-suggested memory. Explicitly shared desktop preferences and individual QQ account preferences have separate scopes. The installed SDK replay verifies a saved preference for remote jobs in Asian time zones, correction to Europe, and forgetting after native runtime restarts on SQLite and PostgreSQL. It checks what the next model call actually receives, including the original task and conversation, and tests subject and topic isolation. The memory grant controls recall. Searching for openings and sending a notification each require their own authorization. [Replay and results](../sdk/python/docs/evidence.md#hosted-reader-and-durable-memory) · [Memory and private-check contract](adr/0003-agent-runtime.md)

The original document-comparison task remains a small regression for submission, goal revision, reconnection and evidence-backed delivery. The blog and desktop can contribute further cases to the same suite. [First workflow](first-workflow.md) · [Coordination scenarios](coordination.md)
