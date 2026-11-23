# QQ Bot for Lunima Desktop

English · [简体中文](qq-bot.zh-CN.md)

This desktop integration is a working example for evaluating Core's event handling, conversation isolation, approvals and recovery. It also lets the workspace owner try a real bot.

Lunima Desktop includes an optional Rust plugin for Tencent's QQ Bot Open API v2. Tencent publishes the HTTP endpoints, event formats, access-token exchange, and reference SDKs in Go, Python, and Node.js. Lunima implements the published protocol directly in Rust. The desktop executor owns the connection and credentials. The model sees a list of permitted operations and their results. [Tencent developer guide](https://bot.q.qq.com/wiki/develop/api-v2/) · [API call guide](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/api-call-guide.html) · [Plugin source](../../crates/lunima-qq-plugin/src/lib.rs)

## Connect a test bot

1. In the QQ developer console, select **WebSocket**, save, subscribe to the events you need, and add your QQ test account to the bot's sandbox if applicable.
2. In Lunima, open **Settings → QQ 机器人 → 安装插件**. Save the AppID and AppSecret, verify the credentials, and select a configured model service and model for replies.
3. Subscribe to private messages and choose **Enable and connect** (启用并连接). New configurations reply from the first private message Tencent delivers from each sender. To restrict replies, set **Private reply scope** (私聊回复范围) to **Authorized contacts only** (仅已授权的联系人). With this option selected, you can find source IDs by sending a message and then add the desired contacts to the reply list. Authorize each group, guild channel, or guild direct conversation separately.
4. Advanced event subscriptions appear in recent activity. Enable image input separately to send supported JPEG or PNG attachments from authorized QQ sources to the selected model.

Upgrades preserve explicit contact lists. For an existing enabled configuration that only discovered private sources, select a reply model and choose **Enable automatic private replies** (开启私聊自动回复) once. Send a fresh private message to verify the change. QQ settings show the WebSocket connection, automatic reply readiness, and the most recent private event separately. If the reply model is missing or unavailable, the connected gateway can still receive authorized messages and the panel shows which prerequisite is missing for automatic replies.

The independent executor can keep receiving messages after the window closes while the computer and executor are running. Disable the plugin to stop its connection and keep its settings. Removing the account clears its credentials and permissions. Removing the plugin also removes its workspace installation. A build can omit QQ entirely with `cargo build --locked -p lunima-desktop --no-default-features --features custom-protocol`. Rust Core and the Python SDK work independently of QQ.

## What the agent can do

| Entry point | Behavior |
| --- | --- |
| A message in QQ | The plugin checks the subscription and reply scope, submits an eligible message to Core, and sends the model's answer to the original QQ message. Redelivery preserves the original task for a previously admitted message. Private, group, guild channel, and guild direct conversations have separate histories. |
| A text request from the desktop owner | The model can discover and describe the QQ operation catalogue. It can read bot, group, guild, channel and member information, and propose actions such as sending a message, recalling it, managing a group, responding to an interaction, or editing a menu. Tencent checks the app's permissions on each call. |
| A QQ inbox query in a regular desktop chat | With the plugin enabled, ask “Summarize the QQ messages this workspace received today.” The agent can check the local gateway and recent private event status, then read text from authorized sources in the encrypted local inbox. You can also ask for the automatic replies that QQ confirmed and Lunima retained. |
| A proposed write | The conversation shows the operation and its complete arguments. Reply **确认执行** or **拒绝执行**. Approval binds to that task and goal version. A changed account or authorization invalidates the old grant. An uncertain platform write stays pending reconciliation. |
| An outgoing local file | In **QQ 素材**, select a file and give its ID to the desktop chat. The plugin can upload it for a direct or group message, upload a Markdown image, or send a multipart channel image. The model receives opaque file IDs. The encrypted local staging area holds up to eight files for one hour, with a 32 MiB per-file and 64 MiB total limit. Tencent imposes its own limits by operation. |

Incoming QQ chats receive a model grant scoped to that conversation. The desktop owner's account management tools belong to the owner. Discovered sources and recent non-message events are visible in settings. Rich messages, restricted APIs, proactive sends, and private-guild moderation depend on QQ's bot entitlements, reply windows, and moderation receipts. A pending moderation receipt records a submission awaiting Tencent's decision. [Message scopes and limits](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/overview.html) · [Platform changes](https://bot.q.qq.com/wiki/develop/api-v2/changelog.html) · [Operation catalogue](../../crates/lunima-qq-plugin/src/operations.rs)

The local inbox retains up to 200 received messages per bot for seven days. Windows DPAPI encrypts the message and reply text in the workspace's `qq-plugin.sqlite`. The agent reads records the executor captured while the corresponding source was authorized. QQ messages that never reached the executor and messages it ignored without saving their text cannot be read back. Ask the sender to resend them after connecting and configuring the relevant subscription and scope. [Local inbox implementation](src-tauri/src/integrations/qq/plugin/mailbox.rs)

## Persona and host integration

Desktop and QQ share the workspace's system instructions. The built-in persona adapts Lingyue Miao's friendly feline voice from Saudade Blog Agent. Explicit user preferences, structured task formats, and the trusted caller's permissions govern each interaction. **Settings → 智能体** displays the active default and allows a workspace override. A Python host can supply a string or a synchronous or asynchronous context resolver using `Runtime(system_instructions=...)`. [Original persona](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/agent/products/blog/persona.py) · [SDK policy](../../sdk/python/docs/policies.md)

Desktop initiates an outbound WebSocket connection. A server deployment can instead publish a public HTTPS Webhook handler and use the plugin's verification and challenge helpers, persist event IDs, and acknowledge accepted events. A blog URL works for this purpose when a handler is deployed at that path. A host that wants to serve QQ actions to other agents over MCP can wrap authorized operations as tools. The desktop integration uses the native Rust interface. [Tencent event delivery](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/event-emit.html) · [Signing](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/sign.html)

## Reproduce the checks

On Windows with the desktop build dependencies, run:

```powershell
cargo test --locked -p lunima-qq-plugin --all-features
cargo test --locked -p lunima-local --test api_only
cargo test --locked -p lunima-desktop integrations::qq
./scripts/desktop.ps1 -BuildOnly
npm --prefix apps/desktop run test:desktop
```

To reproduce the QQ inbox query in WebView2, build the test worker and point the following script at the desktop executable. It delivers a synthetic private message through the QQ event handler, sends two ordinary chat turns through a loopback HTTP model, and checks the plugin receipt for each turn. The second response exercises a malformed model decision. The script writes the chat screenshot to `target/qq-inbox-qa`.

```powershell
$fixture = cargo test --locked -p lunima-desktop --bin lunima-desktop --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.executable } | Select-Object -Last 1 -ExpandProperty executable
node apps/desktop/tests/qq-inbox-chat.mjs target/debug/lunima-desktop.exe $fixture target/qq-inbox-qa
```

The protocol tests exercise the HTTP wire format, TLS uploads, signature verification, WebSocket resumption, and unknown write outcomes. The desktop bridge test runs a real executor and model adapter against local model and QQ endpoints and checks replies to the first private message, a follow-up, and a different contact. It checks the outgoing recipient, original message ID, sequence, and duplicate delivery. The local inbox test queries a received message through a regular desktop conversation while the QQ reply model is unconfigured. The WebView2 tests use disposable workspaces. Live platform acceptance requires an enabled Tencent application, its grants, and a message from a QQ test account.

The Windows installer regression closes the old window while leaving its executor running, then performs an in-place upgrade. It checks that the upgraded app opens a fresh executor and restores the existing QQ settings and workspace data. [Installer upgrade test](../../CONTRIBUTING.md#windows-desktop-and-installer)
