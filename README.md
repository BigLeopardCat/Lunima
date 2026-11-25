# Lunima

English · [简体中文（当前开发文档）](README.zh-CN.md)

Lunima is an embeddable, asynchronous agent runtime and a Windows desktop app built on it. Its product goal is an AI companion with **a point of view and a sense of when to act**. An agent should remember what matters to you, explain its judgment, and change its mind when you give it better evidence.

Suppose you mention an interview for a remote Web3 job. If you have given Lunima permission to follow that topic and read public listings, it could come back to the original chat with a role in your time zone and a suggestion: “They emphasize asynchronous collaboration. Shall we practice an example of handing work across time zones?” It would bring the listing and a practice question. You decide whether to continue, contact the recruiter, or end the follow-up.

It should also be able to disagree. If you ask for the cheapest supplier, and the lowest bidder delivers a week after your Friday deadline, Lunima should point out the conflict, recommend an alternative, and ask which constraint matters more before proceeding.

The name joins *luna*, the moon that also appears in the name 泠月喵, and *anima*, breath or soul. The project starts with a general-purpose kernel so that judgment, permissions, and continuity can hold across different tasks. The interview and supplier scenarios are product acceptance criteria. [Agent judgment and personality](docs/coordination.md#evaluating-agent-judgment-and-personality)

## What you can use today

**Lunima Core** runs multiple agents, tasks, and conversations with a configurable number of workers. A host can change a goal or cancel a task while a tool is running. Core persists goal revisions, grants, checkpoints, and operation receipts. The web application owns admission, rate limits, request routing, and deployment.

**Lunima Desktop** uses configured model APIs. Switch models between turns, work in several chats at once, add requirements to the active task, or authorize an agent to consult a collaborator. The React interface connects through Tauri 2 to a Rust executor. SQLite stores the work and its receipts.

| Component | Where to start |
| --- | --- |
| [Lunima Core](crates/lunima-core) | Rust interfaces for models and tools, task state, scheduling, cancellation, and receipts. Select `sqlite` or `postgres-store` for durable execution. |
| [Python SDK](sdk/python/README.md) | Import `lunima` and register models, async tools, and collaborators against the same Rust core. Both databases are supported. |
| [Local host and CLI](crates/lunima-local) | Local executor and protocol. The `lunima demo-serve` command runs a repeatable development example. |
| [Lunima Desktop](apps/desktop) | Windows chat workspace with a React frontend and a Tauri host. |

Hosts can replace the model, tool providers, and completion policy independently. A completion policy can verify one tool result or a response synthesized from multiple observations. Rust hosts can compose providers. Python hosts can load separately distributed tools by name, use external MCP tools, and expose scoped task operations to other MCP clients. Core enforces configured human approvals before dispatch. Per-task traces omit message bodies, and a reference behavior suite can compare model adapters. [Host extension contract](docs/adr/0004-host-extensions.md) · [MCP tool client](sdk/python/docs/mcp.md) · [MCP task server](sdk/python/docs/mcp-server.md) · [Capabilities and roadmap](docs/roadmap.md#current-capabilities-and-next-steps)

Products choose the topics an agent may follow and the tone of a notification. Rust and Python integrations are available today. A browser TypeScript SDK and official iOS and Android apps are future work. A separate one-shot Weixin example can receive a test phrase in your ClawBot chat and send the resulting demo draft back to that chat. It supports offline replay and an independent check of the account-binding step. [Weixin trial](examples/weixin/README.md)

## Embed Core in a web backend

For an HTTP service, start the sample with `python -m uvicorn app:create_app --factory --app-dir sdk/python/examples/web_host --workers 1` after installing the wheel and configuring the model and test identities. Submit a task, observe its SSE stream and read the result from the task snapshot. The same host can run an equipment assistant or an editorial assistant. [Configuration, requests and output](sdk/python/examples/web_host/README.md)

Python hosts can build a task-scoped tool directory with `ToolCatalog.from_task(task)`, search short descriptions and expand a selected schema. With the current wheel installed, run `python -I -m unittest discover -s sdk/python/tests -p test_catalog.py -v` from the repository root. The terminal reports the scoped search and schema checks. [Tool discovery design](docs/adr/0005-tool-discovery.md)

Core 0.5.0 and Python SDK 0.4.0 support structured tool contracts, deadlines within a task, execution limits and cited retrieval. A host that has already received an authorized event can submit the observation and an optional finding. Core applies the contact policy and records the decision and inbox entry together. With the candidate wheel installed, run `python -I -m unittest discover -s sdk/python/tests -p test_initiative.py -v` from the repository root for per-case results. [Contact and replay contract](sdk/python/docs/initiative.md) · [Host acceptance](docs/host-validation.md) · [Cited retrieval](sdk/python/docs/retrieval.md)

To check generic function calling, install the optional Inspect evaluator and download the pinned Berkeley BFCL data wheel. Run `python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl` to replay the fixed public cases through the SDK and native runtime. Inspect logs in `target/bfcl-inspect/` show tool proposals, scores and actual dispatches. The default uses recorded test answers. [Dependencies, real-model mode and scoring scope](sdk/python/docs/bfcl.md)

To reproduce desktop clarification, run `cargo test --locked -p lunima-local --test api_only ordinary_workspace_clarification_resumes_with_evidence_after_restart`. The test runs the desktop executor with a deterministic model and temporary SQLite store. Its terminal result checks one directory read, a persisted question, a separate completed task and delivery on the original task after restarting the executor.

To check multi-turn tool use, install the pinned τ²-bench environment and run `python -X utf8 -I sdk/python/evals/tau2_lunima/run.py --smoke`. The paired offline results and native tool receipts are in `target/tau2-bench/smoke/`. [Setup, hosted evaluation, and 429 recovery](sdk/python/docs/tau2.md)

In Python, open one `Runtime` during the application lifecycle and share it among request coroutines on the same event loop. Submit with an authenticated user context and return the task ID. A later request can change the goal, cancel it using the observed version, or read progress after an event cursor. A multi-process web application can route work for a database to its runtime owner. [Python SDK](sdk/python/README.md) · [Async support example](sdk/python/examples/support.py)

For a Rust website, enable `postgres-store`. If the two repositories share a parent directory, add the following dependency to your application.

```toml
[dependencies]
lunima-core = { path = "../Lunima/crates/lunima-core", features = ["postgres-store"] }
```

The default crate exposes the common types and model and tool interfaces. With storage enabled, pass your `Model` and `Host` to `Runtime::start`. Each calling thread can open its own `Kernel::session` to submit, inspect, or cancel tasks. A database has one active scheduler. The host sets `workers`. Waiting for a human or a checkpoint frees a worker. A synchronous model or tool call waiting on the network still occupies one. Call the synchronous Rust API from a blocking worker in an async server. Model and tool calls run outside database transactions. [Scheduling and control](docs/adr/0003-agent-runtime.md) · [Pre-dispatch checkpoints](docs/task-lifecycle.md#pre-dispatch-checkpoint)

Existing Rust projects that import `lunima` may keep that dependency name and specify `package = "lunima-core"` and the appropriate storage feature. Local host types are available from `lunima_local::executor`, `lunima_local::protocol`, and `lunima_local::sample`.

With the Python wheel installed, run `python -I scripts/measure-runtime.py --report target/runtime-stability.json` to exercise mixed task lengths, in-flight controls, and a host restart on SQLite. The same workload runs against PostgreSQL and writes a JSON report with queue and control latency distributions. [Workload and PostgreSQL command](docs/coordination.md#measuring-sustained-concurrency)

With SDK 0.3.1, run `python -I scripts/measure-model-pressure.py --report target/model-pressure/sqlite.json` to cancel and revise two in-flight model requests, then restart through a provider cooldown. The report ties each HTTP attempt to its task, goal version and tool receipt. The same workload runs on PostgreSQL. A separate four-request Windows check uses your configured model and records real upstream timings. [Commands and measured results](sdk/python/docs/observability.md#slow-model-calls-and-rate-limits)

The support example uses one worker for two tickets. The first asks for payment details. While it waits, the second finishes with `support`. After the host submits the reply with the authenticated context, task ID, goal version, and question ID, the first finishes with `billing`. Point `DATABASE_URL` at a dedicated example database and run the following command. [Rust example](crates/lunima-core/examples/embedded.rs) · [Execution and storage](docs/adr/0001-local-runtime.md)

```console
cargo run --locked -p lunima-core --example embedded --features postgres-store
```

### Schedule a one-time follow-up

A web or desktop host can schedule an authorized follow-up. Here `context` comes from the authenticated session, `due_at_ms` is the agreed time in UTC Unix milliseconds, and `event_id` stays the same across retries. When due, Core creates a task in the original conversation. If the executor was offline, it catches up on restart.

```rust
use lunima_core::{FollowUp, Grant};

let follow_up = FollowUp {
    source: "interview-reminder".into(),
    event_id,
    due_at_ms,
    goal: "Check public roles for the interview follow-up".into(),
    grants: vec![Grant { tool: "jobs.read".into(), resource: "public-listings".into() }],
};
kernel.schedule_follow_up(&context, &follow_up)?;
runtime.handle().wake_follow_ups();
```

Call `cancel_follow_up` with the same context, source, and event ID to withdraw it. `follow_up_status` distinguishes scheduled, cancelled, and fired events. A fired receipt includes the original task ID. The SQLite and PostgreSQL tests stop an executor, let the due time pass, then start another process and count the resulting tasks and tool calls. [Follow-up contract](docs/task-lifecycle.md#one-time-follow-ups) · [Process tests](crates/lunima-core/tests/follow_ups.rs)

For a topic the user wants to follow, register consent and contact hours through the Python SDK. From an environment with the candidate wheel installed, run `python -I -m unittest discover -v -s sdk/python/tests -p test_initiative.py` to see delivery, suppression and withdrawal results in the terminal. The guide also gives the real-model and Windows upgrade commands and report paths. [Proactive contact](sdk/python/docs/initiative.md)

## Use the Windows desktop app

Open `Lunima_*_x64-setup.exe`. On first install, choose a directory. On upgrade, choose **Update** (更新) to replace the application in place and keep chats, drafts, and encrypted connections. Running the same version offers **Repair** (修复).

To run from source on Windows, install Rust 1.92 or later, the MSVC C++ build tools, Node.js (tested with 20.19.6), and the WebView2 Runtime. From the repository root, run the desktop script.

```powershell
./scripts/desktop.ps1
```

Drag the empty part of the title bar to move the window. Use `Ctrl+K` to search chats by name or task, then click outside the search box, use its close button, or press `Esc` to dismiss it. The title bar has a light/dark switch. Drag the chat list divider to resize it, or focus the divider and use the arrow keys. The settings gear stays at the bottom of the left activity bar when the chat list is collapsed. Settings uses 86% of each window dimension up to 900 × 680 CSS pixels. The category list and page scroll independently. About shows the versions built into the app and the availability of its update source.

With a model that supports native tool calls, tell Lunima “remember this” to save a preference for this conversation. Say “use this in my other desktop chats too” to share it, or “forget the one you just saved” to remove it. When Lunima suggests a memory, the chat offers scope choices before saving. You can still use **Save to memory** (保存为记忆), including to set a preference for a particular QQ account, and review or edit saved items in **Settings → Memory**.

Ask “which chats do I have?” to see active chat titles and states. Ask Lunima to send a greeting to a named chat, or copy a conversation link from its sidebar menu and paste it into the instruction. With an unambiguous target, a greeting goes straight to the other chat. Sent messages appear on the right with their destination. Received messages appear on the left with a link to their source. A recipient with a configured model can answer in its own turn and send the reply back to the originating chat. Opening that reply keeps the originating conversation’s model selected for the next message. Duplicate names prompt a recipient choice. Use `@「完整会话标题」` followed by a question to consult the recipient’s model and scoped history. Each expandable action names the work performed. A follow-up about the conversation you just contacted can use its delivery receipt to identify the recipient. Start Desktop with `./scripts/desktop.ps1`. Run `cargo test --locked -p lunima-local --test api_only owner_pasted_link_and_demonstrative_greet_and_receive_one_reply` to replay a pasted link followed immediately by a greeting. The test checks the persisted message and returned reply in both histories. [Desktop window regression](apps/desktop/tests/team.mjs)

Hover over or focus the ring beside the model picker to see context use. The meter follows the light or dark theme. The default is 512K and existing per-conversation overrides are preserved. The indicator distinguishes reported prompt tokens from estimates and includes a separate estimate for an unsent draft. The gateway compacts older history to fit its input budget. The provider may impose a smaller window. Run `./scripts/check.ps1 -Desktop` on Windows to exercise the chat controls in WebView2.

Open **…** on a chat, or right-click its title, to pin, archive, or delete the entire conversation. Pinned chats appear above recent chats. Open **Archived** (已归档) at the bottom of the list to read or restore a chat. Search also finds archived chats by title. Archiving keeps background work running. Deletion asks for confirmation and removes the chat history and its stored attachments. Finish or stop active tasks before deleting. Deleting the chat also clears its conversation-scoped memories. Workspace files, subject-scoped preferences, and copies already delivered to other chats remain available to their owners.

### Configure models and connections

To try an external host with Tencent's official Python SDK, install the two packages and run `python -I -m unittest discover -s examples/qq-botpy -v` from the repository root. The terminal reports the group isolation, event replay and restart checks. [Sample host and installation](examples/qq-botpy/README.md)

- **Model service** (模型服务). Add a Chat Completions-compatible base URL and API key. Loopback endpoints support HTTP and an empty key. Fetch models when saving or enter model IDs one per line. Click the model name beside Send to switch. The selected service receives the new message and recent exchanges from this chat. On the same model, a follow-up can carry the earlier unanswered text and your clarifications after a model timeout. A new chat starts with empty history.
- **Diagnostics** (诊断日志). After an unexpected reply, open Settings and select Diagnostics. Select a task ID to follow the model decision, plugin dispatch, and receipt for one turn. A QQ inbox read appears as `inbox.recent`. Refresh to see new events or copy the filtered records. Each workspace stores up to 2,000 events for seven days in `diagnostics.sqlite`. Records contain operation names, status, timing and correlation IDs. Message bodies, credentials and contact identifiers are excluded. Collection starts with version 0.6.2.
- **QQ bot** (QQ 机器人). Verify the plugin credentials, choose the reply model and enable WebSocket. For group mentions, enable **群聊 @机器人** and choose individual groups or **接收并回复所有群里的 @机器人**. Ask in desktop chat which groups the bot has seen or who recently mentioned it. A plain reply to a known, authorized recipient can be sent directly. Sensitive operations show **允许执行** and **拒绝** in chat. You can type a change while a decision is pending. The encrypted inbox retains up to 200 received messages per bot for seven days. [Setup, groups, and acceptance commands](apps/desktop/qq-bot.md)
- **Gmail**. Choose the permissions to read, organize, or send mail. **Sign in with Google** (使用 Google 账号登录) opens your system browser for consent. A build with a registered desktop client, or a previously configured workspace, can sign in directly. In self-built copies, import a Google desktop OAuth client JSON with the Gmail API enabled under **Custom OAuth client** (自定义 OAuth 客户端). Cancelling file selection keeps settings open. Before sending, review the recipient, subject, and body. [Google desktop authorization](https://developers.google.com/identity/protocols/oauth2/native-app) · [Gmail scopes](https://developers.google.com/workspace/gmail/api/auth/scopes)

You talk privately to Lunima about the QQ account it operates. **QQ 回复口吻** controls the bot's outward replies and drafts. Enable **让 Lunima 主动告诉我值得关注的 QQ 动态** if you want Lunima to start a desktop chat about something it noticed. A concrete discovery can be worth sharing even when nobody needs to do anything. Open a finding from the bell to see its source and continue the conversation. You can reproduce this in WebView2 using the QQ guide. The test saves `target/qq-inbox-qa/qq-owner-finding.png`. [QQ walkthrough and tests](apps/desktop/qq-bot.md)

Windows DPAPI encrypts connection credentials and Google tokens for the current OS user in the workspace’s `connections.sqlite`. Chat history lives in the local task database. Each model, QQ, and Gmail flow uses its own authorization. Python hosts can supply system instructions per authenticated identity. [SDK policy](sdk/python/docs/policies.md)

OpenCode Go’s DeepSeek V4.1 Flash uses `https://opencode.ai/inference/go/openai/v1` and model ID `deepseek-v4.1-flash`. Lunima sends a stable ID for each conversation. If a workspace region policy blocks this model, check whether **Global** is enabled under **Settings → Privacy → Regions** in the OpenCode console. [OpenCode Go documentation](https://opencode.ai/docs/console/go/)

### Collaborate across chats and follow up

An ordinary desktop conversation can start a plan and assign independent questions to task-scoped research and review helpers. You can also select an existing conversation. Each receiving chat uses its own model and history. The originating task receives replies to its questions and can replan. While the task runs, type additional requirements, answer an outstanding question, or use a goal-change or stop instruction such as `目标改为……` or `停止当前任务`. Earlier demo chats and files remain readable after upgrading, and active legacy tasks can be stopped. [Conversation controls](docs/coordination.md)

The bell opens **Notifications and follow-ups** (通知与跟进). Schedule or cancel a one-time follow-up using local time, or let the agent arrange one for the current turn. The desktop host starts a new chat at the scheduled time and catches up after downtime. Open its notification to return to that chat. In-app notifications appear in the foreground. When enabled, the executor also sends Windows notifications while the window is in the background or closed. Windows settings control banner visibility.

To try concurrency, start a slow request in each of two chats. Send `?` in one to see its latest confirmed status while both requests are still in flight. Cancel one and the other can still deliver. When the provider streams a reply, text appears as it arrives, including the answer from a tool-enabled planner. Run `./scripts/check.ps1 -Desktop` on Windows to exercise this with a controlled endpoint in WebView2 and print the test result to the terminal. [Desktop parallel test](apps/desktop/tests/parallel.mjs)

The default workspace is `%LOCALAPPDATA%\dev.lunima.desktop\workspace`. Historical private drafts are under `drafts/` and approved copies under `shared/`. To use another workspace, run `./scripts/desktop.ps1 -Workspace D:\LunimaTrial`. The client and executor share an executable, and the app starts the executor automatically. The chat styling originated in the [泠月喵 chat interface](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/frontend/public/live2d-widgets/chat-ui.css).

### Search and read web pages with DeepSeek

Web access starts disabled. In Desktop's model service settings, save the official `https://api.deepseek.com/v1` service with its own API key. Edit the saved service and enable web search and reading. New chat turns can discover the `deepseek_web` operations `search` and `fetch` while using any configured chat model. DeepSeek receives the query or target URL. Search returns five summaries by default, up to ten. Fetch returns the source URL, title, up to 12,000 Markdown characters, and a truncation flag.

DeepSeek runs both standalone APIs. Its rates on November 25, 2026 were $0.75 per thousand successful requests with results. If a receipt is lost, Lunima asks the host to check the provider's records. Disabling access or changing the credential invalidates existing task grants. [DeepSeek Search and Fetch API guide and billing](https://api-docs.deepseek.com/guides/search/)

On Windows, run `cargo test --locked -p lunima-desktop metered_web_tools_` from the repository root. The loopback test uses temporary credentials and checks the actual requests, source URLs, truncation, and withdrawal. The result appears in the terminal.

### Work with files from chat

Start the desktop with `./scripts/desktop.ps1`. Open a folder in the sidebar, select **设为此对话的工作目录**, then send a text request such as “Read the project notes and create a summary.md”. Lunima can list directories, read paginated excerpts from text, code, PDF, DOCX and XLSX, and propose a new UTF-8 Markdown or text file at the folder root. Review the filename and contents in chat. Approval creates the file there. Existing files are preserved.

The grant belongs to this conversation and survives restart once the conversation has its first message. The × beside **工作目录** revokes it. Replacing the grant, archiving the conversation or deleting it invalidates pending file operations. Closing the file browser closes its tree. To reproduce the real-window read, approval and file checks with a loopback model on Windows, run `./scripts/check.ps1 -Desktop` and inspect the terminal result. [Desktop file acceptance](apps/desktop/tests/attachments.mjs)

### Run local commands from chat

On Windows, start Lunima with `./scripts/desktop.ps1` or the desktop installer. Open a project folder, select **设为此对话的工作目录**, then enable **允许提议 PowerShell 命令** for that chat. For example, ask “Run Git status here and summarize the uncommitted changes.” Git and other programs must already be installed to use them.

The approval card shows the exact PowerShell script and its starting directory. Approval runs it as the current Windows user, with access to files and programs outside that directory. Each invocation starts a fresh noninteractive shell with a two-minute limit. For an external CLI, end the script with `exit $LASTEXITCODE` to preserve its exact exit code. Expand the turn’s execution record to see its exit code, standard output and standard error. Output is bounded. Cancel the task or revoke command access to stop the running process tree. Changes made before cancellation may already be on disk.

From the checkout, run `./scripts/check.ps1 -Desktop` on Windows. The desktop regression submits a command through chat, checks the file on disk before and after approval, checks both output streams, and declines another command. Results appear in the terminal. [Desktop acceptance](apps/desktop/tests/attachments.mjs)

### Read a website into a local document

With Edge and Node.js installed on Windows, run the following from the checkout. On first use, the launcher downloads the pinned Microsoft Playwright MCP package. It prints the endpoint and allowed origin and starts a separate headless Edge profile. Keep the terminal open while using the browser tool. The installer includes the same launcher and configuration under `browser/` in the installation directory.

```powershell
./apps/desktop/start-browser.ps1 -Origin https://example.org
```

In the intended chat, open **Settings → 浏览器工具**, enter the printed endpoint and website origin, and save. Grant a working folder in the same chat and ask “Read https://example.org/ and save the heading and source to reference.md”. Review the draft before creating the file. The tool reads bounded, visible text from the requested top-level document. This profile disables website JavaScript and downloads. A redirect requires a new request for the final URL within the granted origin. A new chat retains its grant across restarts after the first message is sent. Removing the grant or archiving the chat invalidates its revision.

After building the release, run the following to verify the desktop with real Edge, a local test site and a loopback model. The test prints the path of the created file. [Windows acceptance](apps/desktop/tests/playwright-mcp.mjs) · [Playwright MCP](https://github.com/microsoft/playwright-mcp)

```powershell
npm install --prefix target/playwright-mcp-acceptance --ignore-scripts --no-audit --no-fund --save-exact @playwright/mcp@0.0.86
node apps/desktop/tests/playwright-mcp.mjs
```

### Review and submit a website form

Start the browser service for the website as described above. Open **设置 → 浏览器工具** in the intended conversation, enable **允许填写和提交表单**, and save. Existing website grants stay read-only until you enable this option. Try “On this feedback page, enter ‘Opening hours’ as the subject and ‘What time do you open on Sunday?’ as the message. Show me the form before sending.”

Lunima can inspect and fill a single static HTML form with ordinary text inputs and text areas. Review the source page, submission URL and every field value, then choose **确认提交表单** or **拒绝提交表单**. On approval, the host checks the live form again and forwards its browser-encoded POST body once, without cookies or authentication headers. A verified direct HTML response includes its HTTP status, URL and visible receipt text. Verify any business outcome against what the website actually says. Login, uploads, hidden fields and redirect-based flows are outside this version's supported forms.

The unsent browser draft lasts ten minutes and belongs to the task and goal version that prepared it. After expiry or an executor restart, ask for a fresh draft and review it again. If the website may already have received the submission, check its records before asking for another. From the checkout, `node apps/desktop/tests/playwright-mcp.mjs` exercises approval and refusal in WebView2 with Edge and a local test site. `node apps/desktop/tests/playwright-form-dom.mjs` checks live field changes, redirects and a lost receipt. Both use the pinned MCP installation above and print their results to the terminal.

## What Core and the host each own

| Behavior | What the host or user can observe |
| --- | --- |
| Async execution | Submit and receive an ID. Authorized work can continue after the client closes while the execution node stays online. |
| Durable tasks | Reconnect to see the current goal, finished steps, and unresolved question. |
| Parallel work | Independent tasks and delegated branches can progress while another is waiting. |
| Replanning | A model can revise steps and dependencies after new evidence or a failed tool call. Changes to a task have a visible version and record of in-flight work. |
| Cross-chat coordination | An agent may ask authorized recipients questions and correlate each reply with its originating task. |
| Steering and cancellation | Change or withdraw a task in flight. The receipt records which version took effect and which earlier actions may already have happened. |
| Permission boundaries | The host provides identities, tools, resources, and the UI. Core checks grants before dispatch. Tools enforce the corresponding permission at execution. New recipients, resources, or conflicting commitments can require a human decision. |
| Verifiable delivery | The host can present progress, pending decisions, and an artifact or receipt establishing completion. |

Task records keep an explanation tied to the original evidence and goal. Core stores plan versions, tool receipts, and concrete reasons for waiting. With a topic grant, an agent can recall explicitly saved preferences in later chats. Users should be able to inspect, correct, or erase them. A private background check may end quietly. A finding with evidence and permission to notify can reach the inbox. [Agent runtime design](docs/adr/0003-agent-runtime.md) · [Coordination tests](docs/coordination.md#local-acceptance-tests) · [First long-term memory scenario](docs/roadmap.md#first-long-term-memory-scenario)

Appending to an active task retains its authorized, unfinished collaboration branches. Replacing the goal withdraws the old branches. The host receives the new version and the amount of work already in flight. With a free worker and a model call allowed to overlap, the revised task can proceed before the old model request returns. [Steering an active task](docs/adr/0003-agent-runtime.md#steering-an-active-task)

The desktop file panel can open a folder. Paste a PNG or JPEG into the composer for a vision-capable model, or select an attachment. Text and code preserve line numbers. An optional document plugin reads PDF text layers, DOCX paragraphs and tables, and XLSX sheets and cells. Only files selected and sent enter the model request. [File reader interface](crates/lunima-attachment-api) · [Document plugin](crates/lunima-document-plugin)

## Develop and test locally

Install Rust 1.92 or later and a C toolchain. SQLite is bundled. The first build downloads Cargo dependencies. The developer demo can then run without a model service. Run this command in Windows PowerShell.

```powershell
./scripts/demo.ps1
```

The script starts an executor in a new temporary directory. After the submit client exits, it reconnects to the same task and checks the duplicate submission, snapshot, and last event. On success it prints `Status: completed`, the event count, cursor, draft path, and full text. Open the Markdown draft to follow its four links back to the fixture passages. The printed workspace retains `snapshot.json`, `events.json`, `materials/`, `drafts/`, and the database. The script stops the executor on exit.

To run it manually, start the demo in one terminal.

```powershell
cargo build --locked
./target/debug/lunima --workspace .lunima demo-serve
```

Submit in a second terminal. Keep the returned `task` ID. You can close and reopen the client before checking the result.

```powershell
./target/debug/lunima --workspace .lunima submit --command-id compare-001
./target/debug/lunima --workspace .lunima show <task>
./target/debug/lunima --workspace .lunima events <task> --after 0
```

The snapshot’s `artifact` is the draft’s absolute path. Its `cursor` is the last event included in the snapshot. Pass it to `events --after` to read later events. Repeat a command ID to get the original task, or use a new ID for an independent task. Restart the executor with `demo-serve` in the same workspace to resume. On Linux and macOS the executable path is `target/debug/lunima`.

Run `./scripts/check.ps1` for formatting, Clippy, and tests. [Contribution guide](CONTRIBUTING.md) · [Prototype decisions and recovery boundaries](docs/adr/0002-first-chain.md)

### Change or cancel a task before it writes

Keep the demo executor running. In PowerShell 7, submit a task with a pre-dispatch checkpoint. When `show` reports `waiting`, the fixture model has proposed a draft that includes pricing, and the executor is waiting for release. You can reconnect to the same task later.

```powershell
$cli = './target/debug/lunima'
$runId = [guid]::NewGuid().ToString()
$task = (& $cli submit --command-id "$runId-submit" --pause-before-write | ConvertFrom-Json).task
& $cli show $task
```

Once waiting, change the goal to compare offline behavior only. The revision receipt has version 2. After release, poll `show` for `completed`. Open `artifact` to find product A’s offline behavior, the known conditions and open question for B, and the two sources.

```powershell
& $cli revise $task --version 1 --command-id "$runId-edit" --goal offline-only
& $cli release $task --version 2 --command-id "$runId-release"
& $cli show $task
```

To check cancellation, create another task with the first block and wait for its checkpoint. Run the following commands. Both control receipts report `cancelled` and the task produces zero drafts. Use the last observed goal version in `--version` and reuse a `--command-id` when retrying the same command. [Pre-dispatch checkpoint](docs/task-lifecycle.md#pre-dispatch-checkpoint)

```powershell
& $cli cancel $task --version 1 --command-id "$runId-stop"
& $cli release $task --version 1 --command-id "$runId-release"
& $cli events $task
```

### Recover after an interrupted write

Run `cargo test --locked --test recovery` to stop a real executor after the draft has been written but before SQLite has its receipt. The next executor queries the tool using the original operation ID. If the tool finds the draft, Core records its receipt and completes. If the query times out and another write could duplicate an effect, the task waits for verification across restarts. Once the receipt service recovers, use `lunima recheck <task> --operation <operation>`. [Recovery tests](crates/lunima-local/tests/recovery.rs)

- [First task and acceptance scenarios](docs/first-workflow.md) supplies the two inputs, expected drafts, and repeatable failure cases.
- [Task lifecycle](docs/task-lifecycle.md) defines when submissions, revisions, cancellations, and tool results take effect.
- [Coordination across conversations](docs/coordination.md) covers two assignments, three chats, scheduling, routing, and recovery.
- [Local execution and storage](docs/adr/0001-local-runtime.md) records the responsibilities of Core, the executor, and the host.
