# Lunima Desktop 的 QQ 机器人

[English](qq-bot.md) · 简体中文

这项桌面接入用于验证 Core 的事件处理、会话隔离、授权审批和重启恢复，也让工作区所有者可以直接体验自己的机器人。

Lunima Desktop 随包提供可选的 Rust 插件，对接腾讯 QQ 机器人开放 API v2。腾讯公开了鉴权、HTTP 接口和事件格式，并提供 Go、Python、Node.js 参考 SDK。Lunima 的 Rust 插件直接实现这些协议。桌面执行器持有连接和凭据，模型按本轮授权查看操作清单及回执。[腾讯开发入口](https://bot.q.qq.com/wiki/develop/api-v2/) · [API 调用指南](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/api-call-guide.html) · [插件源码](../../crates/lunima-qq-plugin/src/lib.rs)

## 接入自己的测试机器人

1. 在 QQ 开放平台选择 **WebSocket** 并保存，开通所需事件。如果使用沙箱，将自己的 QQ 账号加入测试成员。
2. 在 Lunima 打开 **设置 → QQ 机器人 → 安装插件**，保存 AppID 和 AppSecret，验证凭据，再为 QQ 回复选择已配置的模型服务和模型。
3. 勾选私聊消息订阅，点击「启用并连接」。新配置可从腾讯送达的第一条私聊开始回复。要限制私聊对象，在「私聊回复范围」选择「仅已授权的联系人」并添加联系人。普通 QQ 群请勾选「群聊 @机器人」，再选择具体群，或勾选「接收并回复所有群里的 @机器人」。保存后在群里重新 @ 一次。频道消息和频道私信分别授权。
4. 其他已勾选的平台事件显示在最近活动中。需要让模型看图时，单独开启图片授权，已授权来源的 JPEG 或 PNG 才会发送给所选模型。

升级会保留明确配置过的联系人名单。旧版已启用但仅用于发现私聊来源时，选好回复模型后点击一次「开启私聊自动回复」，再发一条新消息验证。QQ 设置分别显示 WebSocket 连接状态、自动回复状态和最近私聊事件。回复模型缺失或不可用时，已连接的网关仍可接收已授权消息，面板会提示自动回复缺少的条件。

电脑和独立执行器运行期间，关闭桌面窗口也能继续收消息。「停用并断开」保留配置，「移除 QQ 账号」清理账号凭据和授权，「移除插件」一并移除本工作区的插件安装。如需构建不含 QQ 的桌面程序，运行 `cargo build --locked -p lunima-desktop --no-default-features --features custom-protocol`。Rust Core 与 Python SDK 均可独立使用。

## Agent 如何使用 QQ

腾讯在全量群消息事件中附带被 @ 对象列表。明确 @ 当前机器人的消息沿用群 @ 的授权和回执流程，@ 其他账号或全体成员不会进入群 @ 收件箱。查询未返回正文时，结果仍给出当前群授权范围、最近的接收状态，以及查询范围内仍保留的 @ 到达时间。一个群可以出现在观察列表里，即使桌面从未获准保存该群的消息正文。[腾讯全量群消息事件](https://bot.q.qq.com/wiki/develop/api-v2/autogen/event/group_message_create.html)

| 入口 | 实际行为 |
| --- | --- |
| QQ 来了一条消息 | 插件核对订阅和回复范围，将符合条件的消息交给 Core，模型的回答带原消息 ID 发回原会话。已提交的消息再次投递时沿用原任务。单聊、群聊、频道消息及频道私信的历史分别保存。 |
| 工作区所有者在桌面发文字 | 模型可以发现 QQ 操作、查询参数、读取机器人及群组、频道和成员信息，也可以提出发送或撤回消息、管理群组、响应互动、修改菜单等操作。每次调用仍由腾讯核查应用权限。 |
| 在普通桌面对话查询 QQ 收件箱 | 插件启用后，可以问「总结这个工作区今天收到的 QQ 消息」。Agent 可检查本地网关和最近私聊事件状态，并读取加密收件箱中已授权来源的消息正文。也可以要求查看 QQ 确认送达且 Lunima 已保留的自动回复。 |
| 发送普通文字 | 桌面可以直接向已明确授权的目标发送，也可以回复当前允许且本地收件箱近期收到过消息的来源。仅勾选群 @ 订阅，仍需审核向陌生群首次外发的消息。收到平台回执后才能报告送达。 |
| 审核敏感操作 | 移除成员、发给新目标、群发通知或上传本机文件时，对话显示确认卡。点击「允许执行」或「拒绝」，决定绑定当前请求及目标版本。可以随时在输入框补充或改目标，旧提议会失效。升级前已在等审批的请求仍可处理，回执未知的写入沿原操作编号核实。 |
| 发送本机文件 | 在「QQ 素材」选择文件，把素材 ID 告诉桌面 Agent。它可为单聊或群聊上传文件、上传 Markdown 图片，或发送带本机图片的频道消息。模型只看到所选素材的 ID。本机加密暂存最多八件，单件 32 MiB，总计 64 MiB，一小时后失效。腾讯还会按具体接口检查自己的大小及类型限制。 |

QQ 来访者的模型授权只适用于自己的会话，机器人的管理工具由工作区所有者使用。面板展示已发现的来源以及近期非消息事件。主动发送、群成员管理和私域频道等能力取决于平台授权、消息时限与审核。审核中的回执表示平台已受理，后续结果以腾讯为准。[消息范围与时限](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/overview.html) · [平台变更记录](https://bot.q.qq.com/wiki/develop/api-v2/changelog.html) · [操作清单](../../crates/lunima-qq-plugin/src/operations.rs)

本地收件箱保留最近七天内已接收的消息，每个机器人最多 200 条。消息和回复正文通过 Windows DPAPI 加密后存入工作区的 `qq-plugin.sqlite`。Agent 可查询执行器在来源获准期间保存的记录。未到达执行器的消息和已忽略且未保存正文的消息无法补读。连接并配置相应订阅和授权后，请让对方重新发送。[本地收件箱实现](src-tauri/src/integrations/qq/plugin/mailbox.rs)

## 查看群和群里收到的 @

在普通桌面对话问「机器人见过哪些 QQ 群」，对应工具是 `groups.observed`。问「那个群里最近是谁 @ 了你」，对应 `inbox.recent` 的 `kind=group`，可用 `source_id` 指定群。群清单按当前机器人收到的入群、群 @ 和退群事件维护，分页返回证据和观察时间。离线期间可能错过变化。腾讯可按已知群 OpenID 查群资料，频道列表则用于 QQ 频道。QQ 设置里的「最近群 @ 事件」可区分消息是否到达本机、来源是否获准，以及回复模型是否可用。[腾讯群 @ 事件](https://bot.q.qq.com/wiki/develop/api-v2/autogen/event/group_at_message_create.html) · [按 OpenID 查群信息](https://bot.q.qq.com/wiki/develop/api-v2/autogen/api/v2_groups_group_openid_info.get.html)

已获准使用 QQ 的桌面对话会在规划请求中附上这两项本地读取的参数说明。模型可以首轮选择查询，拿到回执后再回答。其余操作的参数说明按需查询。

查询具体群的成员名单用 `group.members`。腾讯仅对获准的白名单机器人开放这个接口。若返回 `11253`，可联系腾讯平台运营申请接口权限。已接收的群 @ 仍按本地收件箱的订阅和授权范围查询。[腾讯获取群成员列表](https://bot.q.qq.com/wiki/develop/api-v2/autogen/api/v2_groups_group_openid_members.get.html)

模型连接失败时，在「设置 → 诊断日志」按任务查 `model.plan` 或 `model.reply`。日志区分 DNS、TLS、代理、建立连接和 HTTP 错误。Windows 在 TLS 握手期间遇到对端关闭、套接字重置、中止或超时时，会记录「TLS 握手时连接中断」（`tls_interrupted`）。这类中断、临时连接拒绝和建立连接超时都发生在发送模型请求之前。桌面在 300 毫秒后核对当前授权，最多重试一次，两次尝试共用截止时间。证书验证失败会停止连接。已发出 POST 后等待响应超时或断流时，保留原操作供核查。在 Windows 运行 `cargo test --locked -p lunima-desktop integrations::models::transport::tests`，终端会输出回环 HTTPS 的恢复与证书拒绝结果。

模型调用的总时限是 120 秒。等待 HTTP 响应头超时会记录实际用时，HTTP 状态留空。网关明确返回 HTTP 504 时，日志会记录 504。已经开始返回响应后发生的流式传输中断或 JSON 正文读取失败也有各自的记录。按操作编号查看，可分清同一任务中哪一次请求超时、哪一次属于后来的追问。

## 让 Lunima 帮你运营 QQ

Lunima 受工作区所有者委托运营账号，在 QQ 里以泠月喵的身份回复。内部身份和运营说明只供模型判断。泠月喵可以接收反馈、询问缺少的复现信息，并如实确认自己看到了什么。桌面端的投递有单独的回执。

所有者可以从桌面消息点「保存为记忆」，在使用范围中选择「这个 QQ 机器人的运营偏好」。例如可指定优先提醒哪类故障。后台每次评估按当前账号读取至多 16 条偏好，正文总计最多 4096 字节。后续修改或遗忘从下一次评估生效。

每个机器人账号按消息类型和来源 ID 划分会话。连续的私聊沿用该联系人的历史；同一个群里，机器人收到的群 @ 及相应回复共享群会话。桌面所有者和机器人的私聊联系人各自使用独立的主体。当前 QQ 自动回复没有获得 `memory.recall` 主题授权，只会使用本会话的近期历史。泠月喵的口吻来自账号配置，后台给所有者的反馈有单独的桌面对话。[QQ 会话绑定](src-tauri/src/integrations/qq/plugin/relay.rs) · [外部会话授权](../../crates/lunima-local/src/executor/external_chat.rs)

开启主动提醒后，仅凭「保存设置后重开，地址就变回旧值」这样的具体反馈，Lunima 就可以来和你聊，不要求来访者另外说「转告」。如果同一位私聊来访者随后说「把刚才这个情况告诉开发者」，模型可请求核对最近五分钟内至多三条已授权的私聊片段。运营端收到的消息会标为「QQ 用户反馈（待核实）」。在 QQ 设置的「最近主动提醒评估」中，可以看到最近一条是在等待、被略过、被通知策略抑制，还是已写入桌面通知。

在桌面直接告诉 Lunima 给谁回复、想说什么。指定原文时可以照发。请她代拟时，只读操作 `message.compose` 会把可对外使用的写作要求和 QQ 口吻交给所选模型。你可以在桌面讨论、修改草稿，再请她发送。「设置 → QQ 机器人 → QQ 回复口吻」控制对外表达，留空使用泠月喵的默认口吻。桌面规划、操作回执和私下交流都使用 Lunima 自己的声音。升级会保存在本机的旧版全局指令，不再将其用于对话。Python 宿主可通过 `Runtime(system_instructions=...)` 按可信身份配置指令。[QQ 默认口吻来源](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/agent/products/blog/persona.py) · [SDK 配置](../../sdk/python/docs/policies.zh-CN.md)

勾选「让 Lunima 主动告诉我值得关注的 QQ 动态」后，执行器会留意已授权来源的新消息，以及明确选中群的入群事件。所选模型收到来源类别和观察到的文字。群友分享了一个有意思的实验，即使没人提问，Lunima 也可以来和你聊。普通寒暄可以安静略过。铃铛里的发现会写明来源和理由，点开即可在同一个桌面私聊追问。新安装以及从未授予这项权限的旧配置默认关闭此选项。

Windows 会加密待判断的证据和待送达的消息。执行器先保存判断，再发布。进程中断后可以补发，重复投递与相同证据只提醒一次。在判断途中撤回授权，晚到的结果不会进入收件箱。不同 QQ 账号各自使用独立的主人对话。[Core 联系契约](../../sdk/python/docs/initiative.zh-CN.md)

桌面主动建立出站 WebSocket 连接。服务器可以选择 Webhook，自行部署公网 HTTPS 处理程序，用插件校验签名、响应地址验证并持久化接收的事件。博客域名下真正部署了这样的处理程序，相应路径就能作为回调地址。希望用 MCP 把 QQ 工具开放给其他 Agent 的宿主，可以再包装已获授权的操作。桌面版直接走 Rust 插件。[腾讯事件接入](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/event-emit.html) · [签名验证](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/sign.html)

## 复现验收

独立 Python 宿主可以直接使用腾讯官方 SDK。安装 Lunima wheel 和 `qq-botpy==1.2.1` 后，从仓库根目录执行 `python -I -m unittest discover -s examples/qq-botpy -v`。终端报告群 @ 是否进入对应会话、重启重放是否沿用原任务，以及跨群读取是否被拒绝。[Python 示例与依赖](../../examples/qq-botpy/README.zh-CN.md)

在具备桌面构建依赖的 Windows 开发环境中运行

```powershell
cargo test --locked -p lunima-qq-plugin --all-features
cargo test --locked -p lunima-local --test api_only
cargo test --locked -p lunima-desktop integrations::qq
./scripts/desktop.ps1 -BuildOnly
npm --prefix apps/desktop run test:desktop
```

以下 WebView2 回归将合成私聊交给 QQ 事件处理器，核对三个桌面查询的回执和模型请求次数，然后点开一条主动发现、核对已读回执，并在同一私聊追问。普通收件箱和群清单查询各用两次模型请求，故意发送错误决策的收件箱查询用三次。截图 `qq-inbox-chat.png` 和 `qq-owner-finding.png` 写入 `target/qq-inbox-qa`。

```powershell
$fixture = cargo test --locked -p lunima-desktop --bin lunima-desktop --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.executable } | Select-Object -Last 1 -ExpandProperty executable
node apps/desktop/tests/qq-inbox-chat.mjs target/debug/lunima-desktop.exe $fixture target/qq-inbox-qa
```

运行 `cargo test --locked -p lunima-desktop owner_receives_distinct_qq_findings_across_restart_and_revocation -- --nocapture` 可在隔离工作区验收网关到主人收件箱的流程。测试在判断落库、通知尚未发布时强制终止进程，重启后核对原回执。要让实际配置的模型判断合成消息，在 Windows 开发终端执行下列命令。每次选择新的报告路径。

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target) 'qq-owner-contact.json'
cargo test --locked -p lunima-desktop assess_hosted_qq_owner_contact -- --ignored
```

首轮四条消息中，DeepSeek V4.1 Flash 主动报告了需要决定的档期，却略过了一条实用的手工发现。把「具体发现本身就值得聊」列为独立判断依据后，复测中模型分享了手工发现和档期变化，略过寒暄及缺少实质内容的转告要求。另一位评测者在复测前独立写下的六条预期也全部命中，其中两条有意思的观察都没有待办事项。评分检查要不要联系以及提醒是否引用了来源细节。日常 QQ 流量中的打扰率与漏报率仍待观察。

协议测试覆盖实际 HTTP 格式、TLS 上传、验签、WebSocket 续连和写入回执丢失。桌面桥接测试运行真实执行器及模型适配器，用本地模拟的 QQ 和模型端点验证首条私聊、同一联系人的后续消息和另一位联系人的回复。测试核对最终收件人、原消息 ID、分段序号和重放次数。收件箱测试验证尚未配置 QQ 回复模型时也能从普通桌面对话读取已接收消息。WebView2 验收使用隔离工作区。真机验收需要有对应平台权限的腾讯应用，并由 QQ 测试成员发出一条消息。

Windows 安装器回归测试在关闭旧窗口后保留执行器运行，再进行原地升级。测试确认升级后的应用启动新的执行器，并恢复现有 QQ 配置及工作区数据。[安装器升级测试](../../CONTRIBUTING.zh-CN.md)
