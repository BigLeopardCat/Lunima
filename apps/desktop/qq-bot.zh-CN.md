# Lunima Desktop 的 QQ 机器人

[English](qq-bot.md) · 简体中文

这项桌面接入用于验证 Core 的事件处理、会话隔离、授权审批和重启恢复，也让工作区所有者可以直接体验自己的机器人。

Lunima Desktop 随包提供可选的 Rust 插件，对接腾讯 QQ 机器人开放 API v2。腾讯公开了鉴权、HTTP 接口和事件格式，并提供 Go、Python、Node.js 参考 SDK。Lunima 的 Rust 插件直接实现这些协议。桌面执行器持有连接和凭据，模型按本轮授权查看操作清单及回执。[腾讯开发入口](https://bot.q.qq.com/wiki/develop/api-v2/) · [API 调用指南](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/api-call-guide.html) · [插件源码](../../crates/lunima-qq-plugin/src/lib.rs)

## 接入自己的测试机器人

1. 在 QQ 开放平台选择 **WebSocket** 并保存，开通所需事件。如果使用沙箱，将自己的 QQ 账号加入测试成员。
2. 在 Lunima 打开 **设置 → QQ 机器人 → 安装插件**，保存 AppID 和 AppSecret，验证凭据，再为 QQ 回复选择已配置的模型服务和模型。
3. 勾选私聊消息订阅，点击「启用并连接」。新配置默认会从腾讯送达的第一条私聊开始回复。想限制回复对象时，在「私聊回复范围」选择「仅已授权的联系人」。在此模式下，可先发一条消息让插件发现来源 ID，再把需要回复的联系人加入名单。群聊、频道消息和频道私信按会话分别授权。
4. 其他已勾选的平台事件显示在最近活动中。需要让模型看图时，单独开启图片授权，已授权来源的 JPEG 或 PNG 才会发送给所选模型。

升级会保留明确配置过的联系人名单。旧版已启用但仅用于发现私聊来源时，选好回复模型后点击一次「开启私聊自动回复」，再发一条新消息验证。QQ 设置分别显示 WebSocket 连接状态、自动回复状态和最近私聊事件。回复模型缺失或不可用时，已连接的网关仍可接收已授权消息，面板会提示自动回复缺少的条件。

电脑和独立执行器运行期间，关闭桌面窗口也能继续收消息。「停用并断开」保留配置，「移除 QQ 账号」清理账号凭据和授权，「移除插件」一并移除本工作区的插件安装。如需构建不含 QQ 的桌面程序，运行 `cargo build --locked -p lunima-desktop --no-default-features --features custom-protocol`。Rust Core 与 Python SDK 均可独立使用。

## Agent 如何使用 QQ

| 入口 | 实际行为 |
| --- | --- |
| QQ 来了一条消息 | 插件核对订阅和回复范围，将符合条件的消息交给 Core，模型的回答带原消息 ID 发回原会话。已提交的消息再次投递时沿用原任务。单聊、群聊、频道消息及频道私信的历史分别保存。 |
| 工作区所有者在桌面发文字 | 模型可以发现 QQ 操作、查询参数、读取机器人及群组、频道和成员信息，也可以提出发送或撤回消息、管理群组、响应互动、修改菜单等操作。每次调用仍由腾讯核查应用权限。 |
| 在普通桌面对话查询 QQ 收件箱 | 插件启用后，可以问「总结这个工作区今天收到的 QQ 消息」。Agent 可检查本地网关和最近私聊事件状态，并读取加密收件箱中已授权来源的消息正文。也可以要求查看 QQ 确认送达且 Lunima 已保留的自动回复。 |
| Agent 提议写操作 | 对话展示操作名称与完整参数。回复「确认执行」或「拒绝执行」处理这一次请求。批准绑定当前任务和目标版本。更换账号或改变授权会使旧授权失效，平台回执不明的写入会保留待核实状态。 |
| 发送本机文件 | 在「QQ 素材」选择文件，把素材 ID 告诉桌面 Agent。它可为单聊或群聊上传文件、上传 Markdown 图片，或发送带本机图片的频道消息。模型只看到所选素材的 ID。本机加密暂存最多八件，单件 32 MiB，总计 64 MiB，一小时后失效。腾讯还会按具体接口检查自己的大小及类型限制。 |

QQ 来访者的模型授权只适用于自己的会话，机器人的管理工具由工作区所有者使用。面板展示已发现的来源以及近期非消息事件。主动发送、群成员管理和私域频道等能力取决于平台授权、消息时限与审核。审核中的回执表示平台已受理，后续结果以腾讯为准。[消息范围与时限](https://bot.q.qq.com/wiki/develop/api-v2/server-inter/message/overview.html) · [平台变更记录](https://bot.q.qq.com/wiki/develop/api-v2/changelog.html) · [操作清单](../../crates/lunima-qq-plugin/src/operations.rs)

本地收件箱保留最近七天内已接收的消息，每个机器人最多 200 条。消息和回复正文通过 Windows DPAPI 加密后存入工作区的 `qq-plugin.sqlite`。Agent 可查询执行器在来源获准期间保存的记录。未到达执行器的消息和已忽略且未保存正文的消息无法补读。连接并配置相应订阅和授权后，请让对方重新发送。[本地收件箱实现](src-tauri/src/integrations/qq/plugin/mailbox.rs)

## 人设与宿主接入

桌面和 QQ 共用工作区系统指令。默认沿用泠月喵亲切活泼的猫系语气，称呼遵循用户偏好，任务输出遵循要求的格式，权限以可信身份为准。在「设置 → 智能体」可以查看默认指令、保存自己的版本或恢复泠月喵。Python 宿主通过 `Runtime(system_instructions=...)` 配置固定文本，也可以提供按上下文返回文本的同步或异步函数。[泠月喵原始设定](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/agent/products/blog/persona.py) · [SDK 配置](../../sdk/python/docs/policies.zh-CN.md)

桌面主动建立出站 WebSocket 连接。服务器可以选择 Webhook，自行部署公网 HTTPS 处理程序，用插件校验签名、响应地址验证并持久化接收的事件。博客域名下真正部署了这样的处理程序，相应路径就能作为回调地址。希望用 MCP 把 QQ 工具开放给其他 Agent 的宿主，可以再包装已获授权的操作。桌面版直接走 Rust 插件。[腾讯事件接入](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/event-emit.html) · [签名验证](https://bot.q.qq.com/wiki/develop/api-v2/dev-prepare/interface-framework/sign.html)

## 复现验收

在具备桌面构建依赖的 Windows 开发环境中运行

```powershell
cargo test --locked -p lunima-qq-plugin --all-features
cargo test --locked -p lunima-local --test api_only
cargo test --locked -p lunima-desktop integrations::qq
./scripts/desktop.ps1 -BuildOnly
npm --prefix apps/desktop run test:desktop
```

下面的 WebView2 回归把合成私聊交给 QQ 事件处理器，再通过本机 HTTP 模型发送两轮普通聊天，分别核对插件执行回执。第二轮会重现模型返回错误调用格式的情况。聊天截图写入 `target/qq-inbox-qa`。

```powershell
$fixture = cargo test --locked -p lunima-desktop --bin lunima-desktop --no-run --message-format=json |
    ForEach-Object { $_ | ConvertFrom-Json } | Where-Object { $_.executable } | Select-Object -Last 1 -ExpandProperty executable
node apps/desktop/tests/qq-inbox-chat.mjs target/debug/lunima-desktop.exe $fixture target/qq-inbox-qa
```

协议测试覆盖实际 HTTP 格式、TLS 上传、验签、WebSocket 续连和写入回执丢失。桌面桥接测试运行真实执行器及模型适配器，用本地模拟的 QQ 和模型端点验证首条私聊、同一联系人的后续消息和另一位联系人的回复。测试核对最终收件人、原消息 ID、分段序号和重放次数。收件箱测试验证尚未配置 QQ 回复模型时也能从普通桌面对话读取已接收消息。WebView2 验收使用隔离工作区。真机验收需要有对应平台权限的腾讯应用，并由 QQ 测试成员发出一条消息。

Windows 安装器回归测试在关闭旧窗口后保留执行器运行，再进行原地升级。测试确认升级后的应用启动新的执行器，并恢复现有 QQ 配置及工作区数据。[安装器升级测试](../../CONTRIBUTING.zh-CN.md)
