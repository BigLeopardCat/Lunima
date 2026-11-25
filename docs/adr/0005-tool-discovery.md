# 0005 Task-scoped tool discovery

[简体中文](0005-tool-discovery.zh-CN.md)

Status: proposed. The first increment exercises a catalog view in the Python SDK. Integrating discovery with every desktop planner and model transport is a subsequent step.

## Decision

A request to “find the refund policy” can refer to a file in the current workspace or to a vendor's website. Listing every parameter for every installed tool spends context without resolving that ambiguity. Giving the model only tool names leaves it guessing parameter shapes.

Use three distinct operations: **search for a capability, describe its contract, execute an authorized call**. Each stage has its own input, output and failure semantics.

| Stage | Behavior |
| --- | --- |
| Scope | The host authenticates the task and selects its grants, available providers and resource scope. Build the searchable view from those visible definitions. Invisible entries cannot affect ranks, counts or pagination. Treat incoming chat messages, tool output and web pages as data. |
| Search | Supply a small set of common capabilities directly when its schemas fit the tool budget. For the rest, rank summaries by identifier, description, host-maintained vocabulary and relevant domain. Prefer exact IDs, support English and Chinese, cap the result count and allow zero matches. Index provider metadata only. |
| Describe | Return the selected definition's exact input schema, effect and receipt meaning. A host can attach permitted resource constraints and known billing behavior. A known ID can go directly to this stage. Ambiguous destinations can prompt a question. |
| Execute | The existing Core dispatch path validates the current task version, resource grant and arguments. An old description confers no permission. Preserve the same approval, cancellation, operation ID and uncertain-outcome handling as a directly registered tool. |

## Sources and responsibilities

- **Codex** searches deferred metadata and makes matching tools available on the next model call. Its documented BM25 implementation gives a reproducible lexical baseline. [Tool search specification](https://github.com/openai/codex/blob/main/codex-rs/core/src/tools/handlers/tool_search_spec.rs)
- **Claude Code** can start with MCP tool names and server instructions, then load definitions on demand. It also documents a fallback for deployments whose API rejects tool search. [MCP tool search](https://code.claude.com/docs/en/mcp#scale-with-mcp-tool-search)
- **DeepSeek Harness** ties typed inputs and outputs to a registry and policy-aware execution pipeline. Agent restrictions narrow the visible tools. Native calls and programmatic execution share that registry. [Tools package](https://github.com/deepseek-ai/deepseek-harness/blob/master/packages/core/tools/README.md)

Core owns grants, dispatch and receipts. SDK and harness integrations own ranking, description budgets and model-wire presentation. Desktop and Web hosts own the actual filesystem, network and account adapters. DeepSeek can perform a public web search or fetch through its first-party API. A workspace provider can find a file. Either tool should be discoverable through the same interface. [DeepSeek Search & Fetch](https://api-docs.deepseek.com/guides/search/)

Static provider metadata may be cached. A cached visible set or expanded definition must be scoped by identity, grant revision and provider revision. Revalidate at dispatch. Ordinary diagnostics can record selected IDs, latency, description bytes and invalid-field feedback. Private queries, web content and credentials remain outside those logs.

## First implementation and planner adoption

In a Python model callback, build `ToolCatalog.from_task(task)`. Use `catalog.names(after=..., limit=20)` to browse authorized IDs in stable pages. For “read this URL”, call `catalog.search(query)` and use a candidate's `id` in `catalog.describe(id)`. Search returns up to five summaries by default. Description returns the full contract for that ID. The catalog can run offline. The host still supplies the model's tools and returns decisions to the runtime. Desktop currently offers operation names and on-demand descriptions through its plugin planner.

For the cross-provider planner, serialize the directly available definitions first and count their size against the current turn's tool budget. Keep a selected definition available for the next model call, including a retry that corrects a field. This avoids a second discovery round trip for the same operation. When a grant or plugin revision changes, drop that selection and resolve it against the current task. If two providers expose `search`, keep their qualified IDs distinct. A workspace search and a paid public search have different destinations and effects.

With an ordinary function-calling API, the first request can expose discovery functions. After a selection, the adapter supplies the chosen tool's actual schema in its next request. A provider offering native deferred tools can perform the same transition through its own protocol. A failed discovery returns an empty shortlist or a focused question; it must never silently broaden the task's resource scope.

### Desktop folder grants

Selecting a directory in the file browser lets the user pick attachments. Assigning it as a conversation's working folder separately grants the desktop owner chat access to the `workspace_files` operations. The host stores the canonical root and an opaque revision. Models use relative paths. Replacing or revoking the grant, archiving the chat or deleting it invalidates that revision. A pending approval still refers to its original revision.

The provider lists entries, reads document excerpts and creates a new Markdown or plain-text file after approval. A successful creation receipt contains the relative filename and byte count. An existing destination is preserved. [Provider and grant tests](../../apps/desktop/src-tauri/src/source_folders/tools.rs)

The desktop owner can also opt into local command execution for this conversation. Enabling or disabling it rotates the folder revision. The new grant may expose `workspace_files.run_command`, classified as a write regardless of the proposed script. Core binds approval to the command, task and revision. The Windows host starts PowerShell in the selected directory with the current user's OS permissions. The directory selects the starting location and does not confine the process. The host records an attempt before launch. Recovery can use the stored receipt or leave an interrupted attempt pending verification. Replaying a command ID must never launch a second process.

### Desktop browser grants

A desktop owner can bind one loopback Playwright MCP endpoint and one website origin to a conversation. The executor fixes the tool names and argument schema. The model can propose a URL. For each approved scope, a navigation opens a fresh MCP session and reads the main document using a fixed host expression. The adapter checks the actual URL before returning a bounded receipt containing the source, visible text and truncation flag. Page text is evidence for the current task. Creating a file uses a separate folder grant and approval.

Changing or revoking the grant invalidates its revision. A lost navigation receipt can mean that the website already received a request. Recovery preserves that uncertainty and the original operation ID. The supplied launcher starts an isolated session, limits browser requests to the selected origin and disables website scripts. [Adapter](../../apps/desktop/src-tauri/src/browser_mcp.rs) · [Browser configuration](../../apps/desktop/playwright-mcp.json)

When the conversation owner explicitly enables forms, the browser grant revision also exposes `prepare_form` and `submit_form`. Existing read-only revisions omit both operations. Preparing a form holds its isolated live page against the task, goal version and permission revision for ten minutes. Every submission goes through Core action approval. The host checks the captured page, same-origin destination and exact field values and records an attempt before dispatch. To avoid browser-level retransmission, the host intercepts the native POST, verifies its exact encoded payload and sends that payload once without site credentials or automatic redirects. A missing response remains uncertain across restarts. [Form provider](../../apps/desktop/src-tauri/src/browser_mcp/forms.rs)

## Acceptance

1. A request to search the open folder favors workspace search. A request to search the official site favors web search. An explicit URL to read favors web fetch. Search and describe perform no external operation.
2. An underspecified request may produce a bounded shortlist or a clarification. A hidden tool cannot surface via an exact-name search, ranking or description.
3. Revoke a grant after description and before dispatch. Verify rejection and zero provider calls. An incoming cross-conversation message cannot transfer tool authority.
4. Compare eager schemas, plugin-local description and cross-provider discovery at several catalog sizes. Keep model, queries and grants fixed. Record task success, wrong dispatches, time to first useful tool, and prompt tokens.

Start with lexical retrieval. Add embeddings or a model-assisted ranker when held-out queries demonstrate missed capabilities and the improvement survives the same permission and latency tests. This proposal makes no performance claim against the three products.

## What changed after replaying existing airline traces

The 14 official τ² airline tool schemas occupy 10,365 bytes of compact JSON. The complete list of authorized names takes 322 bytes. Across 109 previously successful simulations from both arms, searching the first simulated user message and expanding the first match averaged 1,463 bytes for five or fewer summaries and one definition. Only 34 of 109 shortlists included the first tool the agent actually called. These figures measure payload size and agreement with earlier behavior. The traces can share tasks across arms and exclude unsuccessful episodes. No model saw the new catalog during this replay.

Consequently, a shortlist is a hint. When a small authorized toolset fits, show its names so the model can identify prerequisites that the user did not mention. For a large catalog, offer paginated names and let the model search again for the *current step* after clarification or a receipt. Keep the full-definition path for small schemas. Turning on deferred discovery by default needs a paired end-to-end evaluation of task success, time to the first useful action and actual billed tokens. [Airline evaluation](../../sdk/python/docs/tau2.md)
