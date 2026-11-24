# QQ Bot for Lunima Desktop

English · [简体中文](qq-bot.zh-CN.md)

This desktop integration is a working example for evaluating Core's event handling, conversation isolation, approvals and recovery. It also lets the workspace owner try a real bot.

Lunima Desktop includes an optional Rust plugin for Tencent's QQ Bot Open API v2. Tencent publishes the HTTP endpoints, event formats, access-token exchange, and reference SDKs in Go, Python, and Node.js. Lunima implements the published protocol directly in Rust. The desktop executor owns the connection and credentials. The model sees a list of permitted operations and their results. [Tencent developer guide](https://bot.q.qq.com/wiki/develop/api-v2/) · [API call guide](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/api-call-guide.html) · [Plugin source](../../crates/lunima-qq-plugin/src/lib.rs)

## Connect a test bot

1. In the QQ developer console, select **WebSocket**, save, subscribe to the events you need, and add your QQ test account to the bot's sandbox if applicable.
2. In Lunima, open **Settings → QQ 机器人 → 安装插件**. Save the AppID and AppSecret, verify the credentials, and select a configured model service and model for replies.
3. Subscribe to private messages and choose **Enable and connect** (启用并连接). New configurations reply from the first private message Tencent delivers. To restrict replies, select **仅已授权的联系人** under **私聊回复范围** and add the desired contacts. For ordinary QQ groups, enable **群聊 @机器人** and select the groups, or enable **接收并回复所有群里的 @机器人**. Save and send a fresh @mention. Guild channels and guild direct conversations have separate scopes.
4. Advanced event subscriptions appear in recent activity. Enable image input separately to send supported JPEG or PNG attachments from authorized QQ sources to the selected model.

Upgrades preserve explicit contact lists. For an existing enabled configuration that only discovered private sources, select a reply model and choose **Enable automatic private replies** (开启私聊自动回复) once. Send a fresh private message to verify the change. QQ settings show the WebSocket connection, automatic reply readiness, and the most recent private event separately. If the reply model is missing or unavailable, the connected gateway can still receive authorized messages and the panel shows which prerequisite is missing for automatic replies.

The independent executor can keep receiving messages after the window closes while the computer and executor are running. Disable the plugin to stop its connection and keep its settings. Removing the account clears its credentials and permissions. Removing the plugin also removes its workspace installation. A build can omit QQ entirely with `cargo build --locked -p lunima-desktop --no-default-features --features custom-protocol`. Rust Core and the Python SDK work independently of QQ.

## What the agent can do

| Entry point | Behavior |
| --- | --- |
| A message in QQ | The plugin checks the subscription and reply scope, submits an eligible message to Core, and sends the model's answer to the original QQ message. Redelivery preserves the original task for a previously admitted message. Private, group, guild channel, and guild direct conversations have separate histories. |
| A text request from the desktop owner | The model can discover and describe the QQ operation catalogue. It can read bot, group, guild, channel and member information, and propose actions such as sending a message, recalling it, managing a group, responding to an interaction, or editing a menu. Tencent checks the app's permissions on each call. |
| A QQ inbox query in a regular desktop chat | With the plugin enabled, ask “Summarize the QQ messages this workspace received today.” The agent can check the local gateway and recent private event status, then read text from authorized sources in the encrypted local inbox. You can also ask for the automatic replies that QQ confirmed and Lunima retained. |
| Sending a plain text message | Desktop can directly send to an explicitly authorized recipient or a currently permitted source with a recent message in the local inbox. A group mention subscription alone does not authorize a first outbound message to an unknown group. A sent claim needs the platform receipt. |
| Reviewing a sensitive action | Removing members, sending to a new destination, broadcasting and uploading local files open a review card. Select **允许执行** or **拒绝**. The card binds the exact request and goal version. Type an amendment at any time to revise the task and supersede the old proposal. An older pending approval remains available after upgrade. An uncertain write retains its operation ID for reconciliation. |
| An outgoing local file | In **QQ 素材**, select a file and give its ID to the desktop chat. The plugin can upload it for a direct or group message, upload a Markdown image, or send a multipart channel image. The model receives opaque file IDs. The encrypted local staging area holds up to eight files for one hour, with a 32 MiB per-file and 64 MiB total limit. Tencent imposes its own limits by operation. |

Incoming QQ chats receive a model grant scoped to that conversation. The desktop owner's account management tools belong to the owner. Discovered sources and recent non-message events are visible in settings. Rich messages, restricted APIs, proactive sends, and private-guild moderation depend on QQ's bot entitlements, reply windows, and moderation receipts. A pending moderation receipt records a submission awaiting Tencent's decision. [Message scopes and limits](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/overview.html) · [Platform changes](https://bot.q.qq.com/wiki/develop/api-v2/changelog.html) · [Operation catalogue](../../crates/lunima-qq-plugin/src/operations.rs)

The local inbox retains up to 200 received messages per bot for seven days. Windows DPAPI encrypts the message and reply text in the workspace's `qq-plugin.sqlite`. The agent reads records the executor captured while the corresponding source was authorized. QQ messages that never reached the executor and messages it ignored without saving their text cannot be read back. Ask the sender to resend them after connecting and configuring the relevant subscription and scope. [Local inbox implementation](src-tauri/src/integrations/qq/plugin/mailbox.rs)

## Find groups and mentions

In a regular desktop chat, ask “Which QQ groups has this bot seen?” (`groups.observed`) or “Who mentioned the bot in this group?” (`inbox.recent` with `kind=group` and an optional `source_id`). The first tool uses local join, @mention and removal events for this bot. Its pages carry the evidence and observation time. A bot that was offline can miss changes. Tencent publishes group information for a known group OpenID. The guild list covers QQ guilds. In QQ settings the last group event shows whether a new mention reached this workspace, whether the source was authorized and whether a reply model was available. [Tencent group mention](https://bot.q.qq.com/wiki/develop/api-v2/autogen/event/group_at_message_create.html) · [Group information by OpenID](https://bot.q.qq.com/wiki/develop/api-v2/autogen/api/v2_groups_group_openid_info.get.html)

For a first-turn model failure, open **设置 → 诊断日志** and inspect the task's `model.plan` events. A transient connection refusal or connection timeout before transmission can trigger one retry after 300 ms. The original deadline and current authorization apply to both attempts. The diagnostic stage distinguishes DNS, TLS, proxy, connection and HTTP failures. A lost response to an accepted POST requires a new decision from the caller.

A model call has a 120-second deadline. A timeout while waiting for HTTP response headers records elapsed time and leaves HTTP status empty. A gateway that actually returns HTTP 504 produces a status code. After a response starts, interrupted streaming and incomplete JSON bodies have their own diagnostic stages. Use the operation ID to distinguish an older request from a follow-up in the same task.

## Running QQ on the owner's behalf

Lunima operates your bot. Tell it privately who to reply to and what you want to say. If you supply exact wording, it can send that text. If you ask for a draft, the read-only `message.compose` operation gives the selected model the public writing brief and QQ reply style. You can discuss or change the draft before asking Lunima to send it. **Settings → QQ 机器人 → QQ 回复口吻** controls the bot's outward voice. A blank field uses Lingyue Miao. Desktop planning, receipts and private conversation use Lunima's own voice. Older workspace instructions stay in local storage and are no longer applied. Python hosts can set trusted instructions per identity using `Runtime(system_instructions=...)`. [Original QQ voice](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/agent/products/blog/persona.py) · [SDK policy](../../sdk/python/docs/policies.md)

Enable **让 Lunima 主动告诉我值得关注的 QQ 动态** to allow private contact. The executor evaluates new authorized messages and join events for explicitly selected groups. It sends the selected model the source type and observed text. An interesting experience can start a conversation in its own right. Routine greetings can end quietly. A finding appears in the bell with its source and Lunima's reason. Open it to continue in the same private desktop conversation. The notification checkbox is off on a fresh install and after upgrading a configuration that never granted it.

The executor encrypts pending evidence and proposed messages on Windows. It persists the model's decision before publication. A restart can finish delivery, repeated events and identical evidence produce one notification, and withdrawing consent prevents an in-flight judgment from reaching the inbox. Each QQ account has its own private conversation. [Core contact contract](../../sdk/python/docs/initiative.md)

Desktop initiates an outbound WebSocket connection. A server deployment can instead publish a public HTTPS Webhook handler and use the plugin's verification and challenge helpers, persist event IDs, and acknowledge accepted events. A blog URL works for this purpose when a handler is deployed at that path. A host that wants to serve QQ actions to other agents over MCP can wrap authorized operations as tools. The desktop integration uses the native Rust interface. [Tencent event delivery](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/event-emit.html) · [Signing](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/sign.html)

## Reproduce the checks

A standalone Python host can use Tencent's official SDK directly. With the Lunima wheel and `qq-botpy==1.2.1` installed, run `python -I -m unittest discover -s examples/qq-botpy -v` from the repository root. The terminal reports whether group mentions produced scoped draft tasks, replayed once across restart and rejected cross-group access. [Python sample and dependencies](../../examples/qq-botpy/README.md)

On Windows with the desktop build dependencies, run:

```powershell
cargo test --locked -p lunima-qq-plugin --all-features
cargo test --locked -p lunima-local --test api_only
cargo test --locked -p lunima-desktop integrations::qq
./scripts/desktop.ps1 -BuildOnly
npm --prefix apps/desktop run test:desktop
```

To reproduce the experience in WebView2, build the test worker and point the script below at the desktop executable. It delivers a synthetic private message through the QQ event handler, checks two chat turns and their tool receipts, opens a proactive finding, verifies the read receipt and asks a follow-up in the same conversation. It saves `qq-inbox-chat.png` and `qq-owner-finding.png` in `target/qq-inbox-qa`.

```powershell
$fixture = cargo test --locked -p lunima-desktop --bin lunima-desktop --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.executable } | Select-Object -Last 1 -ExpandProperty executable
node apps/desktop/tests/qq-inbox-chat.mjs target/debug/lunima-desktop.exe $fixture target/qq-inbox-qa
```

Run `cargo test --locked -p lunima-desktop owner_receives_distinct_qq_findings_across_restart_and_revocation -- --nocapture` to exercise the native gateway-to-inbox path with isolated state. The test interrupts a process after judgment and before publication and checks the original receipt after recovery. To test the actual configured model with synthetic observations, set the following variables in a Windows developer shell. Use a fresh report path for each run.

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target) 'qq-owner-contact.json'
cargo test --locked -p lunima-desktop assess_hosted_qq_owner_contact -- --ignored
```

In the first four-case run, DeepSeek V4.1 Flash reported the scheduling decision but stayed quiet about a useful craft discovery. The judgment instructions were changed so a concrete discovery could justify contact on its own. With that change, the model shared the craft discovery and the scheduling change and ignored the greeting and the empty demand to forward a message. It also matched all six expectations written by an independent reviewer before replay, including two interesting observations that required no action. The scorer checks the contact decision and a grounding detail. These ten synthetic messages do not measure notification quality on everyday QQ traffic.

The protocol tests exercise the HTTP wire format, TLS uploads, signature verification, WebSocket resumption, and unknown write outcomes. The desktop bridge test runs a real executor and model adapter against local model and QQ endpoints and checks replies to the first private message, a follow-up, and a different contact. It checks the outgoing recipient, original message ID, sequence, and duplicate delivery. The local inbox test queries a received message through a regular desktop conversation while the QQ reply model is unconfigured. The WebView2 tests use disposable workspaces. Live platform acceptance requires an enabled Tencent application, its grants, and a message from a QQ test account.

The Windows installer regression closes the old window while leaving its executor running, then performs an in-place upgrade. It checks that the upgraded app opens a fresh executor and restores the existing QQ settings and workspace data. [Installer upgrade test](../../CONTRIBUTING.md#windows-desktop-and-installer)
