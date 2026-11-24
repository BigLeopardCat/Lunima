# ADR 0003 · How an agent remembers, resumes work and initiates contact

English · [简体中文](0003-agent-runtime.zh-CN.md)

Lunima keeps a stable agent identity across tasks. Desktop and web hosts can change the model, tools or database. The host accepts responsibilities granted by the user and determines which material the agent may access and where it may deliver a result. Core enforces those boundaries and records what happened at each step.

## How work progresses

| Object | Ownership and purpose |
| --- | --- |
| Agent | `tenant + subject + agent` identifies a particular user's agent. The product defines its role and consistent principles of judgment, such as explaining a trade-off when requirements conflict. These principles can carry over to another model. Actual behavior needs evaluation in real conversations. |
| Conversation and task | A conversation determines the available context and recipients. It may contain several tasks. Each task has its own goal version, grants and event sequence. Collaborators receive only the questions and resources authorized for them. |
| Work plan | The model can return `Decision::UpdatePlan` to record steps, dependencies and a reason for revising the current goal's plan. A completed step cites a tool observation or delivered collaborator reply from the same goal version. Plan dependencies describe order. `Act` dispatches a tool and `Delegate` starts independent branches across conversations. New evidence can prompt a plan revision. A changed user goal starts a new version and preserves the previous plan for replay. |
| Intermediate state | A snapshot includes dispatched actions awaiting receipts, streaming progress, recorded observations and `waiting_on`. A wait can point to a user question, delivery approval or refusal, collaborator tasks, an external operation awaiting verification, or a pre-dispatch checkpoint. Waiting for a person or collaborator releases a slot. An uncertain write is reconciled using its original operation ID. |
| Observation and control | The host reads or waits for events using a per-task cursor. The dispatch of a slow tool is visible while the tool runs. After a disconnect, the host reads forward from its last sequence number. Cancellation, revision and dispatch take effect in commit order. Late receipts stay with their original operation. |

Core currently runs one active scheduler and a bounded pool of worker threads per database. Independent tasks, conversations and collaboration branches share the slots. A model or tool waiting on the network still occupies its worker thread. The scheduler discovers cross-process submissions by rescanning. The same runtime can wake it immediately. Measure concurrency with the intended host, connection pool and provider quotas.

Each calling thread in a Rust host can hold its own `Kernel::session`. A Python web backend can open one `Runtime` for the application's lifetime and share it among request coroutines on the same event loop. A multiprocess web host routes requests to the runtime owner. Core acceptance covers correct delivery under concurrency, recipient isolation, timely control and recovery after restart. The web backend owns HTTP ingress, rate limiting, service discovery and replica scheduling.

### Steering an active task

When a user sends a message while a tool is running, the host can pass it to the original task with `Control::Steer`. Appending retains the original goal and authorized collaboration branches. Replacing withdraws unfinished branches from the old version. The control connection runs independently of worker threads. One transaction updates the goal version, handles outstanding waits, records the number of in-flight actions and writes the control receipt. Desktop can immediately display the user's words, the accepted version and the number of affected branches.

The scheduler reserves slots by task and goal version. If the host marks model inference or an independent read as safe to overlap, the new version can start when a slot is available. An old response stays with its original operation. When every slot is busy, the runtime can still accept the new goal and acknowledge it. Actions with external effects wait for the original receipt by default before the new version advances. Existing steps are revalidated against the new goal. After an append, the model can consult the previous plan. Task history preserves the order of additions, replacements and feedback after a disconnect.

## How memory enters the model context

- The task's working record contains its plan, tool observations and replies. The host assembles recent exchanges from the same conversation. Long-term memory is keyed by tenant, subject, agent, topic and name. Every entry retains its source conversation, source task and revision.
- When the user explicitly saves, corrects or deletes a memory, the host calls `change_memory`. The write checks the source identity and expected revision. Only one concurrent edit at the same revision succeeds. Retrying the same command returns its original revision. Deletion clears the memory text and retains the revision that prevents a stale write from restoring it. The original chat follows its own history policy.
- A new task needs a `Grant::memory_topic` to include that topic in the model snapshot. Each read uses the current memory contents. The host can page through entries and their sources. Each model read includes at most 16 authorized memories. Preferences can inform a decision. Accessing a mailbox, sending a message and controlling a device each require their own grants.

## When proactive work produces a user message

A user might ask, “Watch this repository and let me know when something affects Windows installation.” The host binds that topic to a read-only source, an authorized private conversation and a wake-up condition. A timer or source signal starts an internal check. After inspecting the evidence, the model can finish quietly or propose a finding explaining the impact. The user grants permission for the topic and the agent can judge when to check, how to explain the change and whether it warrants an interruption.

`schedule_background_check` uses the durable timer and catches up after a restart. A wake-up alone is recorded in execution history. To publish `ConcludeCheck(Some(finding))`, Core verifies the current goal version, evidence from this task, the recipient grant and a source-scoped finding ID. Deduplication and inbox insertion commit in one transaction. `ConcludeCheck(None)` finishes quietly. Revoking the check while a read is in flight cancels the active task and prevents a late read from sending a message. User-scheduled reminders use `schedule_follow_up`.

A Rust host that has already received an authorized event can call `Kernel::record_interest_observation` with the recipient context, topic revision, stable event ID, observation and optional finding. The interest grant must match the observation's tool and resource. Core stores the evidence, applies the same contact policy and commits the private check, decision and any inbox entry together. Concurrent replays return one receipt. Reusing an ID with different evidence or a different decision conflicts. A revoked interest rejects new reports. The host remains responsible for authenticating the observation and deciding what the selected model may read.

The product still has to decide when casual conversation warrants proposing an ongoing interest, how much to spend on checks and how frequently the user may be interrupted. The first product trial should let users authorize a topic and see the source, the specific impact and a way to stop in the original private conversation. [Two scenarios for evaluating agent judgment and personality](../coordination.md#evaluating-agent-judgment-and-personality)

## Extending host capabilities

Images are native model inputs. The host supplies images selected by the user through the model's vision input. Document plugins receive authorized file bytes and return excerpts with page, paragraph or cell locations. Text and code retain line numbers. The desktop host manages folders and reads the files the user selects. File parsers are host dependencies. [Document plugin interface](../../crates/lunima-attachment-api/src/lib.rs) · [Bundled readers](../../crates/lunima-document-plugin/src/lib.rs)

The host can map web search, URL fetching and MCP services to concrete tools and resources that return sources and evidence. For a known repository, the host can read release records directly. In the proposed IoT extension, reading and changing a device's state would require separate grants. A write would carry a device ID and operation ID. Uncertain receipts would trigger a lookup of the original operation, with resubmission restricted to adapters that can safely retry it. The host would own device protocols, connections and credentials. [External results and restarts](../task-lifecycle.md#external-results-and-restarts)

For a known public repository, the GitHub Releases API is a direct first source. On the open web, search discovers candidate URLs and fetching retrieves citable source material. Gemini models that support Google Search grounding can use provider search. A host needing reuse across models can integrate an independent search service. Google's Developer Knowledge MCP searches Google developer documentation. Gmail has a separate MCP service requiring user authorization, described as a developer preview at the time of this decision. [GitHub Releases](https://docs.github.com/en/rest/releases/releases) · [Gemini search grounding](https://ai.google.dev/gemini-api/docs/google-search) · [Google Developer Knowledge MCP](https://developers.google.com/knowledge/mcp) · [Gmail MCP](https://developers.google.com/workspace/gmail/api/guides/configure-mcp-server)

SQLite and PostgreSQL run the same acceptance cases for cross-conversation memory, concurrent corrections, forgetting, plan recovery, quiet checks, duplicate findings, revocation during execution and observing slow tools within the right conversation. [Agent runtime tests](../../crates/lunima-core/tests/agent_runtime.rs) · [Parallel execution tests](../../crates/lunima-core/tests/parallel.rs) · [Cross-conversation tests](../../crates/lunima-core/tests/agents.rs)

## Using Core from Python

The host provides models, tools and artifact validation. Authorization, versioning, external receipts and visible history follow the same kernel contract. [Host extension contracts](0004-host-extensions.md)

The Python SDK distributes an executable built from the same Rust Core in platform wheels. A website opens a `Runtime` once for its application lifetime, supplies its own `Model` and `Tool` implementations and submits tasks with an authenticated context. The Python event loop handles control receipts and callbacks from Rust workers independently. Slow tools can keep waiting while an append or cancel returns a receipt. Core assigns task IDs, goal versions, operation IDs and event sequence numbers. Cross-language acceptance runs against an installed wheel and exercises the same execution semantics as desktop. [Python SDK](../../sdk/python/README.md) · [Cross-process acceptance](../../sdk/python/tests/test_runtime.py)

LangGraph provides a point of comparison for stateful agents, durable execution and human intervention. Lunima currently exposes tasks, plans, tool calls, collaborating conversations and event streams. Plans record dependencies and evidence. A model executes an individual tool with `Act` and starts independent collaboration branches with `Delegate`. A host can run its own business graph to choose the next decision. [LangGraph overview](https://docs.langchain.com/oss/python/langgraph/overview)
