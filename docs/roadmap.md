# Core and Python SDK roadmap

English · [简体中文](roadmap.zh-CN.md)

## Current capabilities and next steps

The embeddable alpha pairs Rust Core 0.5.4 with Python SDK 0.4.4. One scheduler owns a task database, and host-configured workers execute independent tasks concurrently. A host authenticates users, chooses grants and routes requests to that owner. SQLite and PostgreSQL support the same control and recovery contracts. [Host acceptance and reproduction](host-validation.md) · [Python API](../sdk/python/docs/api.md)

| Capability | Current behavior | Where to verify it |
| --- | --- | --- |
| Tool extension | Scoped discovery carries a JSON schema, effect and receipt description. The next model turn can repair an invalid field before a provider receives an operation. Rust, Python and MCP share the contract. | [Provider conformance](../sdk/python/docs/extensions.md#structured-arguments-and-receipts) |
| Durable execution | Tasks persist goal versions, plan revisions and evidence. A deadline inside a task frees the worker. Human replies, checkpoints, peer results and elapsed deadlines resume work. | [Task lifecycle](task-lifecycle.md) · [Coordination](coordination.md) |
| Observation and limits | Hosts can inspect slot occupancy and time from admission through worker entry, first model, dispatch and receipt. An operation budget or deadline holds one task while siblings continue. | [Observability](../sdk/python/docs/observability.md) |
| Memory and retrieval | Context budgets cover cited passages, authorized memories and conversation history. Conversation-scoped facts are private to the current conversation. Subject-scoped preferences can be recalled across conversations with a topic grant. Corrections and forgetting apply to subsequent recall. The optional PostgreSQL retriever supports full-text and vector indexes. | [Retrieval contract](../sdk/python/docs/retrieval.md) · [Evidence and memory replay](../sdk/python/docs/evidence.md) |
| Proactive contact | Hosts register a topic and contact policy. Core records the decision to publish or suppress a finding with its evidence, checks consent and handles quiet hours and duplicates. | [Contact policy and real-model evaluation](../sdk/python/docs/initiative.md) |

The earlier sustained workload used 4,096 tasks per profile on each store. With four workers and a rolling window of 16 clients, acceptance-to-first-dispatch P95 was 268 ms on SQLite and 347 ms on PostgreSQL over loopback. Each profile cancelled 512 and delivered 3,584 tasks. [Workload and commands](coordination.md#measuring-sustained-concurrency)

## Release priorities for Web developers

### Desktop agent acceptance

Core persists tasks, dependencies, peer replies and goal versions. The desktop host supplies those facts with the owner's request. An ordinary desktop chat can start a plan using its current task, provider and grants. An attempted answer with unfinished steps returns the outstanding step IDs to the planner. It can gather evidence, revise the plan, wait for a peer or ask the owner a specific question. The model sees an explicit unqueried directory state before the first lookup and actual pages after it.

Prioritize three checks across unfamiliar domains and phrasings. Verify that the model can resolve the subject from conversation receipts. Interrupt a wait or restart the host and check which goals and actions survive. At delivery, compare the result against each user requirement, including any work that is still blocked. Report model choices separately from host-enforced guarantees. Deterministic replays establish state and side-effect counts. Held-out trials with a real model measure the quality of its decisions. [Desktop end-to-end checks](../apps/desktop/tests/team.mjs)

As of 2026-11-25, Core and the Python SDK are embeddable alpha software. An independently deployed Web host has exercised single-owner concurrency, restart recovery and idempotent writeback. The SDK exposes tools, resource grants, system instructions, approvals, execution limits and context policies. A wheel runs the two-conversation example. Integrators still translate provider responses into `Decision` objects, derive `Context` and grants from authenticated identities, and implement idempotency and reconciliation for their own business writes. These steps account for much of the difference between integrating an existing backend and quickly starting a new domain agent. [Deployed host](host-validation.md) · [Runnable example](../sdk/python/examples/support.py) · [Policy API](../sdk/python/docs/policies.md)

| Priority | Deliverable | Acceptance |
| --- | --- | --- |
| Verified desktop regression | Resolve a target and the owner's subsequent intent across desktop turns. Distinguish directory lookup, message delivery and delegation. Surface delivered, awaiting information and unable to execute as distinct outcomes. | Replay a greeting request, a target link and permission to choose the wording. Deliver once to the intended recipient. Revoked and foreign targets receive nothing. |
| Verified SDK baseline | Ship a replaceable reference model adapter covering instructions, discovery, structured calls, field repair, receipts and final delivery. Demonstrate a minimal domain configuration using the public APIs. | Install a wheel into a clean environment. Change two tools, instructions and identity-derived grants to run a second domain with the same model loop, without changing Rust or copying the desktop planner. |
| Verified Web example | Ship a runnable Python Web host demonstrating runtime lifespan, identity binding, submission, streaming task events, steering, approval and reconnect. | Run two users on SQLite and PostgreSQL. Exercise read, denial, approved write, restart and reconciliation by operation ID. A reconnect resumes the same task. |
| P0, independent onboarding | A developer who did not implement the example integrates a third domain from the public guides. | Use their model, two new tools, resource grants and a review policy. Record every point that required consulting or copying internal code, and fix the public interfaces and instructions accordingly. |
| P1, release and model behavior | Exercise clean installs and upgrades. Record provider limits, timeouts, time to first useful operation, tool selection errors and task success. | Reproduce install and migration. Compare discovery strategies under the same model and tasks. Cover field repair and crash recovery deterministically. Disclose missing hosted episodes. |
| P2, demand-driven extensions | Add scoped and revocable cross-conversation evidence references, richer memory retrieval and plugins. Design scheduler failover separately when needed. | Identify a host requirement that existing interfaces cannot fulfill and verify isolation, provenance and recovery. |

Core changes should address guarantees that multiple hosts need to share, such as durable waits, version and receipt conflicts, or dispatch after authorization changes. Evaluate selection, clarification and domain configuration in the SDK/harness first. The host owns authentication, HTTP/SSE, business resource ownership, billing and service deployment. Trace a desktop failure to its responsible layer before changing Core.

**Current status.** Desktop 0.6.10 passed multi-turn greeting, duplicate delivery and in-place upgrade tests from 0.6.9. The SDK 0.4.2 candidate includes the replaceable Chat Completions adapter. The installed wheel ran both the equipment and editorial domains through real HTTP with SQLite and PostgreSQL. The tests exercised cross-identity denial, reconnect, pending approval across restart and exactly one sample ledger write after replayed approval. A loopback service supplied model responses. The next release gate is an independent developer integrating a third domain and their own model from the public guide, including a real provider's behavior under field correction, latency, rate limits and steering. Prioritize SDK integration and diagnostics at this stage. [Web example and reproduction](../sdk/python/examples/web_host/README.md)

### Validate migration with Saudade Blog Agent

The migration target is the full Lingyue blog agent. Use its LangChain model loop, LangGraph interrupt and resume behavior, and DBOS schedules as the baseline. Integrate Lunima at the Python composition root. Keep blog identity, domain tools, persona, article evidence, business transactions and browser events in their existing layers. The deployed support worker provides evidence for its own workflow. [Blog agent architecture and entry points](https://github.com/BigLeopardCat/saudade-blog-agent/blob/main/docs/en/architecture.md)

1. **P0 starts with one complete read path.** In an isolated host, use the existing web entry point and article tools to take a reader question through authorized discovery, reading, citation and a visible answer. Verify that an ambiguous article reference can be clarified on the same task and that a second identity cannot read the conversation. Record pinned versions, the first useful tool action, final sources and each step that required private SDK internals. Record the developer's independence separately.
2. **P1 compares interaction and recovery.** With the same inputs and grants, compare steering, disconnection, review and restart across runtimes. Use an isolated write ledger. Lose a receipt after the blog commits, reconcile by operation ID and count actual writes. Before transferring schedules, verify time zones, overdue execution, cancellation and notification deduplication. Give each task one runtime owner. Run paired standard agent evaluations when the model, discovery or decision policy changes. Keep Core concurrency and recovery regressions on both databases.
3. **P2 follows observed gaps.** Provide a minimal reproduction and identify the layer that owns the missing public contract. For example, define provenance, visibility and read behavior after revocation before adding cross-conversation references to article evidence. Extend parity to author editing and authorized administration, then switch by conversation. Let the old runtime finish or recover its own active tasks and approvals.

**P0 read path verified by the blog host.** The host tested Blog Agent `09bd849c` against SDK 0.4.3 in an isolated deployment using Chromium, the original article widget, the Rust blog backend and a SQLite task store. On article 129, the first tool call read the published revision with `get_article_detail`. After a clarification, an Agent restart and a page reload, the reader's reply resumed the same task. The widget displayed a matching quotation and a clickable source. A second account received HTTP 404 and its SDK identity could not read the task. Replaying the HTTP reply reused its receipt without an extra model call.

The integration used the public SDK. The host persisted the mapping from browser turn IDs to pending SDK input requests. A deterministic Chat Completions service selected the actions. When Lingyue's hosted model chooses to read or clarify remains open. P1 covers approval and write recovery. [SDK decisions](../sdk/python/src/lunima/contracts.py) · [Reference adapter](../sdk/python/src/lunima/chat_completions.py)

## Architecture boundaries

The desktop priority is local CLI work. Desktop 0.6.14 introduces reviewed PowerShell commands from an owner conversation, including a starting directory, an exit code and captured output. Processes and their Windows permissions belong to the desktop host. Core already supplies approval, cancellation and recovery. Longer builds need incremental output and an explicit execution budget. An interactive terminal would additionally need a persistent session, input routing and reconnect semantics. [Try local commands](../README.md#run-local-commands-from-chat)

Desktop 0.6.11 gives an owner conversation a working folder for listing, reading document excerpts and creating a reviewed text file. Desktop 0.6.12 adds a conversation-scoped adapter for Microsoft Playwright MCP. It reads visible text from an explicitly granted website and can use the existing folder tool to propose a document with that source. [Desktop folder contract](adr/0005-tool-discovery.md#desktop-folder-grants) · [Playwright MCP](https://github.com/microsoft/playwright-mcp)

Desktop 0.6.13 extends this workflow to static, same-origin text forms. Each submission binds the reviewed destination and field values to a live browser draft. The workflow can deliver the text of a direct response and hold an uncertain outcome when the website response is lost. [Form workflow](../README.md#review-and-submit-a-website-form)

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

### Discovering desktop capabilities

[Proposed contract and acceptance cases](adr/0005-tool-discovery.md)

Desktop currently gives the planner a catalog of permitted plugin operations, a few descriptions of common reads and an on-demand describe operation. The SDK composes registered tools and enumerates connected MCP providers. A next acceptance case is to search for tools by intent across providers, return a bounded list from the current grants, load one schema and complete a scoped workspace edit with verification. The desktop host supplies the filesystem operations. Core enforces the task grants and records execution receipts. [Desktop plugin catalog](../crates/lunima-local/src/plugins.rs) · [SDK tool registry](../sdk/python/src/lunima/registry.py)

A host can also deliver an owner-authorized message to a visible conversation through an in-flight operation. The recipient gets the source conversation and the time of delivery. Reading additional history from that source requires separate authorization. [Python API](../sdk/python/docs/api.md)

## First long-term memory scenario

Desktop owners can save or forget a memory in chat and choose the scope of an agent-suggested memory. Explicitly shared desktop preferences and individual QQ account preferences have separate scopes. The installed SDK replay verifies a saved preference for remote jobs in Asian time zones, correction to Europe, and forgetting after native runtime restarts on SQLite and PostgreSQL. It checks what the next model call actually receives, including the original task and conversation, and tests subject and topic isolation. The memory grant controls recall. Searching for openings and sending a notification each require their own authorization. [Replay and results](../sdk/python/docs/evidence.md#hosted-reader-and-durable-memory) · [Memory and private-check contract](adr/0003-agent-runtime.md)

The original document-comparison task remains a small regression for submission, goal revision, reconnection and evidence-backed delivery. The blog and desktop can contribute further cases to the same suite. [First workflow](first-workflow.md) · [Coordination scenarios](coordination.md)
