# ADR 0004 · Core and host extension contracts

English · [简体中文](0004-host-extensions.zh-CN.md)

Lunima Core provides bounded parallel execution, versioned tasks, authorization, durable events and recovery through receipts. The host chooses the model, integrates tools and defines the evidence required for a business deliverable. Desktop, Python applications and other hosts all depend on Core. Adding a model provider, retrieval system, file format or device protocol usually requires implementing the relevant host interface.

## Extension points

| Contract | Core responsibilities | Implementer responsibilities |
| --- | --- | --- |
| `Model` | Provide a snapshot at the current goal version, validate the decision and advance the task. | Use the snapshot to choose an action, plan, delegation, question or deliverable. The implementation may use an external model, business rules or both. |
| `CompletionPolicy` | Check the plan and pending delegations. Commit an accepted artifact against its goal version. Verify approval and the original operation receipt when external delivery is required. | Validate the proposed artifact against the current snapshot and decide how to use observations, collaborator results or other verifiable evidence. |
| `Host` / `ToolRegistry` | Route exact tool names to registered providers and check resource grants in the dispatch transaction. | Implement action handlers, declare which operations may overlap and provide lookup for original operation receipts. Manage credentials and external systems. |
| `TaskContext` / `Grant` | Enforce tenant, subject, conversation, agent, tool and resource boundaries. | Derive context from a trusted identity. Select the capabilities and collaborators available to this task. |
| `Kernel` / `Scheduler` | Manage submissions, revisions, cancellations, recovery, task event cursors, conversation history and scheduler ownership. | Choose the database and number of worker slots. Decide how to transport and present messages and notify recipients. |

A host can implement `Host` directly. To combine independent providers, register them by tool name in `ToolRegistry`. One provider may serve several names. Registration rejects duplicate names. The running host uses the registry supplied at startup. Installation and authorization are separate decisions. Every dispatch of a registered tool still requires a grant for its resource.

## Harness and kernel boundaries

The harness calls the model, supplies evidence and proposes the next step. The SDK provides replaceable components. Assign each behavior according to the guarantee that must survive a change of model or host.

| Core enforces | SDK defaults or extension points | Web or desktop host supplies |
| --- | --- | --- |
| Task versions and transitions, concurrent dispatch, waiting and cancellation, checkpoints, stable operation IDs, receipts and recovery | Model protocol translation, context assembly, tool discovery and schema budgets, field repair, clarification and replies | Authentication, identity-to-resource mapping, credentials, providers, business tools and completion criteria |
| Resource-scoped dispatch, durable action approvals, message recipient scope and execution state of plans and dependencies | Proposing plans and next actions, choosing collaborators and identifying observations worth sharing | Ownership of business objects, approval policy, background and notification consent, HTTP/SSE, deployment and external reconciliation |

For an equipment loan, the model proposes a request and the SDK translates it into an action. Core checks the grant and approval, then dispatches with a stable ID. The business tool commits or reconciles the record using that ID. A host can replace the whole planner while preserving the dispatch checks. Deciding what “that conversation” refers to is dialogue policy. Authorized recipients and replay-safe delivery are kernel contracts.

## From proposal to recovery

1. The model proposes an `Action` containing a tool name, resource and input. Before dispatch, Core verifies that the task is still running, the goal version matches, the applicable grants and delivery approval are valid, and the host supports the action. If a newly proposed action lacks an implementation, the task records a failure and the tool receives zero calls.
2. Core persists the operation ID and dispatch event before passing the context, task ID and goal version to the provider. Slow calls run outside the database transaction while the host continues receiving controls. A provider explicitly declares independent reads that can safely overlap goal versions.
3. After a restart or an uncertain external outcome, Core requests a receipt for the original operation ID. The provider can return an applied result, confirm that a retry under the original ID is safe, or report that the outcome remains unknown. If the provider for an already dispatched operation is temporarily missing, Core keeps the record pending verification. When the original implementation is available again, the host can recheck by ID.
4. If a Python tool raises `TimeoutError`, the SDK preserves that error category for Core. The operation first waits for verification, even when the tool supports safe retries under the same ID. After the host requests `recheck`, Core uses the current goal and grants to decide whether to retry. A late result always retains its original operation and version.

## Artifacts and external delivery

Rust's `Runtime::start` and `Kernel::tick` default to `ObservedOutput`. An artifact must exactly match either a tool receipt on this goal version or the reply of a completed task delegated by this goal version. For example, A can ask B for a status reading and return B's answer using only the grant to delegate to B. The reading runs with B's scoped tool grant. The parent snapshot identifies the child task and its answer. Inspecting the underlying tool call requires access to the child task. Run `cargo test --locked -p lunima-core --features sqlite --test agents` to exercise the single-worker round trip across a database reopen. The same contract runs with the `postgres-store` feature against a dedicated database.

A host can supply its own policy with `start_with_completion` or `tick_with_completion`. The policy runs outside a transaction using the snapshot from the proposal. Recovery can call it again, so it must be repeatable and have no external side effects. A rejection can fail only the goal version that is still current. The same policy validates content proposed for delivery. Once delivery is approved, the recorded final result comes from the executed external operation. Background checks have explicit decisions for quiet completion and publishing a finding.

## Observable state

A task event stream resumes from its monotonically increasing per-task sequence number and can be read in pages. Conversation history is scoped to the full identity and returns visible tasks. A task ID from the same conversation acts as the page cursor. Each page is returned in creation order and the host prepends earlier pages. Private background checks stay hidden. A published finding exposes only its delivered content. The model adapter uses host policy to select history, memory and source material for the model context.

Python providers can distribute tools using the `lunima.tools` package entry point. The host selects which providers to load. Rust applications can register types implementing `Host` directly. Language-specific hosts handle protocol adapters, plugin discovery and distribution. The same Rust implementation advances state and interprets receipts. [Python extension examples](../../sdk/python/docs/extensions.md) · [Rust registry contracts](../../crates/lunima-core/tests/tool_registry.rs) · [Cross-language acceptance](../../sdk/python/tests/test_extensions.py)

## Policy, protocol and diagnostics

An event adapter may run in the platform SDK's own language. It accepts authenticated platform events, maps the account and conversation to a trusted principal, and submits a stable command ID through the public Lunima SDK. Outbound operations use a registered tool or an explicitly bound MCP tool. The adapter retains the platform receipt and correlates uncertain writes with the original operation. Run a single ingress owner for each bot session. The desktop currently links its Rust providers at build time. An independently packaged desktop provider would also need host-managed launch, credentials and shutdown. [Tencent SDK host with restart and isolation tests](../../examples/qq-botpy/README.md) · [MCP transports](../../sdk/python/docs/mcp.md)

Desktop treats an operation's external effect and its need for individual review separately. Its workspace plugin contract defaults writes to review. A provider can recognize a write already covered by consent for a specific destination. Core still records a write operation and its receipt, and the host rechecks the plugin revision and consent at dispatch. Tasks created before the new grant retain their reviewed write path. The QQ adapter uses this for plain messages to known, authorized recipients. Editing a pending request invalidates its approval. [Desktop policy and examples](../../apps/desktop/qq-bot.md)

Hosts register each capability provider independently of the model. A provider has a stable identity, lists its operations, describes their arguments and classifies their effects. The host grants a specific resource and can bind that grant to a configuration revision. Check the revision again immediately before a side effect. When an installation or credential changes, stale actions lose authority to dispatch. Retain the original operation ID and receipt for reconciliation across a restart. The host owns installation, account configuration and event transport. The Rust and Python contracts can be exercised with independent test providers. [Rust provider registry](../../crates/lunima-core/tests/tool_registry.rs) · [Python extension contracts](../../sdk/python/tests/test_extensions.py)

A trusted host supplies system instructions to the model adapter. External service descriptions, tool results, user input and long-term memory retain their distinct origins. Tool providers map an authorized resource to the actual file, collection or service account. Core checks the exact tool and resource, then applies the tenant and subject's rules for human approval. Review binds the task, goal version and complete proposed action. Rust Core 0.3 adds variants to `Control` and `WaitReason`. Hosts that exhaustively match those enums need to handle the new approval and refusal states. [System instructions and human approval](../../sdk/python/docs/policies.md)

MCP is an optional adapter. When consuming external tools, the host chooses the server, tools, argument mappings and credentials. When exposing tasks to clients, the host restricts their identity scope and capabilities. The standard-stream protocol between the SDK and its bundled native executable is private to that distribution. External applications connect through the public SDK or MCP. [Importing MCP tools](../../sdk/python/docs/mcp.md) · [Exposing tasks over MCP](../../sdk/python/docs/mcp-server.md)

Diagnostic reads reuse durable event sequences and their access controls. New events record the database time, goal version and original operation ID where applicable. Diagnostic records omit user text, system instructions, action arguments and receipt bodies. Fields absent from older databases are returned as null. Behavioral evaluations run the candidate model in a separate process and score its actual proposals, permissions and receipts. [Observability](../../sdk/python/docs/observability.md) · [Behavioral evaluation](../../sdk/python/docs/evaluation.md)
