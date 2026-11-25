# Lunima

[English](README.md) · 简体中文

Lunima 想做一个**有主见、做事有分寸的 AI 搭档**。我们用「主体感」描述这种体验。相处久了，你能认出它看问题的一贯风格。它记得你在意什么，能形成自己的判断，也愿意因为你补充的一条事实而改变看法。你把事情交给它，在约定的范围里，它会自己决定接下来什么值得做。

比如，某天你聊起要准备 Web3 远程岗位的面试。你平时允许 Lunima 跟进求职话题、查公开资料，它就能在空闲时翻一翻招聘信息和面试经验。发现一份符合你时区的岗位后，它可以主动在原来的私聊里问你：「你上次担心远程协作这轮。这个岗位特别看重异步沟通，我建议先练一个跨时区交接的例子。」随消息附上岗位原文和练习题。你可以接着聊，也可以让它结束这个话题。联系招聘方、投递简历由你另行决定。

它也应当敢于提出异议。假设你交代「选报价最低的供应商」，但最低报价写明下周才交货，而你此前定下的期限是本周五。Lunima 应该指出这两条要求冲突，给出自己的建议：「我倾向于选第二家，多花一点能保住周五的交期。如果预算优先，我们就得改日期。」它把依据和取舍告诉你，等你决定，再按新的要求继续。

为支撑这样的搭档，项目先做一个**智能、稳定、通用的异步智能体内核**。判断要有依据，断线或改口后事情接得上，同一套执行机制也要能服务求职以外的任务。*Luna* 是月，呼应「泠月喵」的月；*anima* 是呼吸、灵魂。Lunima 想保留的主体感，就在它何时多想一步、何时说出不同意见，又何时把决定交还给你。

## 第一版交付什么

**Lunima Core** 是可嵌入的并发 Agent 运行时。宿主可同时提交多个对话，设置执行槽位，在工具执行期间追加要求或取消任务。Core 保证任务版本、授权、检查点和操作回执的一致性。网站开发者掌握入口限流、请求路由、进程分配与部署。

**Lunima Desktop** 是使用 Core 的 Windows 应用。配置模型 API 后，可以逐轮切换模型、同时运行多个对话、在原对话补充要求，或允许智能体向协作者求证。React 界面通过 Tauri 2 连接 Rust 执行进程，SQLite 保存任务和回执。求职跟进与主动提出异议的产品目标另有[主体感验收用例](docs/coordination.zh-CN.md#主体感怎样验收)。

### 仓库入口

Python 宿主可在模型回调中用 `ToolCatalog.from_task(task)` 建立任务工具目录，先搜索摘要，选中后再展开完整参数。装好当前 wheel 后，在仓库根目录运行 `python -I -m unittest discover -s sdk/python/tests -p test_catalog.py -v`，终端会列出授权范围、排序和参数展开的验收结果。[工具发现设计](docs/adr/0005-tool-discovery.zh-CN.md)

宿主可以分别替换模型、工具提供者和完成判据。一个任务可以交付工具的原始结果，也可以按宿主规则核验多项结果组成的答复。Core 统一处理任务版本、并行调度、资源授权、交付确认和回执恢复。Rust 宿主可组合多个提供者，Python 宿主可按名加载独立发行的工具包。[内核与宿主扩展契约](docs/adr/0004-host-extensions.zh-CN.md)

Python 宿主还可以通过 MCP 接入已有工具服务，或向其他 MCP 客户端开放一组限定范围的任务接口。按主体配置的人工审批在 Core 派发动作前生效。宿主可按任务读取不含消息正文的运行记录，并以相同的固定用例比较不同模型适配器的行为。[MCP 工具接入](sdk/python/docs/mcp.zh-CN.md) · [向 MCP 客户端开放任务](sdk/python/docs/mcp-server.zh-CN.md) · [当前能力与下一步](docs/roadmap.zh-CN.md#当前能力与下一步)

| 组件 | 从这里开始 |
| --- | --- |
| [Lunima Core](crates/lunima-core) | Rust 模型与工具接口、任务状态、调度、取消和回执。使用 `sqlite` 或 `postgres-store` 启用持久执行 |
| [Python SDK](sdk/python/README.zh-CN.md) | 在 Python 中导入 `lunima`，注册模型、异步工具和协作者，复用同一 Rust 内核。支持 SQLite 和 PostgreSQL |
| [本地宿主与 CLI](crates/lunima-local) | 独立执行进程和本机通信协议。命令行程序 `lunima` 另提供显式的开发者演示入口 `demo-serve` |
| [Lunima Desktop](apps/desktop) | React 对话工作台和 Tauri 窗口。桌面与 CLI 共用本地宿主 |

Lunima 跟进哪些话题、用什么语气提醒用户，由产品决定。Core 在工具派发前核验授权和任务状态。网站后端可通过 Rust 或 Python 接入。面向浏览器的 TypeScript SDK 随首个实际网站接入确定，iOS 和 Android 属于后续官方应用。

微信私聊有一个独立的试接示例。它把本人发给 ClawBot 的一次测试口令交给本地执行器，再将实际生成的比较草稿回到原对话。可以先离线回放，或只实测腾讯绑定入口。[微信试接](examples/weixin/README.zh-CN.md)

### 嵌入网站后端

要跑 HTTP 服务，先安装 wheel、配置模型和测试身份，再执行 `python -m uvicorn app:create_app --factory --app-dir sdk/python/examples/web_host --workers 1`。提交后可以订阅任务事件，在快照中查看答复。同一个宿主可切换设备借用和编辑选题两个领域。[配置、请求与输出](sdk/python/examples/web_host/README.zh-CN.md)

Core 0.5.0 和 Python SDK 0.4.0 支持结构化工具、任务内定时等待、执行限额和带来源的检索。宿主收到已授权事件后，可以提交观察，并按需附上一条值得分享的发现。Core 应用联系策略，在同一事务记录判断与收件箱消息。安装候选 wheel 后，从仓库根目录执行 `python -I -m unittest discover -s sdk/python/tests -p test_initiative.py -v`，终端显示逐项结果。[主动联系与重放契约](sdk/python/docs/initiative.zh-CN.md) · [双宿主与升级验收](docs/host-validation.zh-CN.md) · [上下文与检索](sdk/python/docs/retrieval.zh-CN.md)

安装可选的 Inspect 评测依赖并下载固定版本的 Berkeley BFCL 数据 wheel 后，执行 `python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl`，即可通过 SDK 和原生内核运行固定公开样本。在 `target/bfcl-inspect/` 的 Inspect 日志可核对工具提议、得分和实际派发。默认使用预写答案复验接线。[依赖、真实模型运行方式与评分范围](sdk/python/docs/bfcl.zh-CN.md)

要复验桌面对话的追问续办，运行 `cargo test --locked -p lunima-local --test api_only ordinary_workspace_clarification_resumes_with_evidence_after_restart`。测试用固定模型响应、临时 SQLite 和桌面执行进程，终端报告验证结果。它检查目录只读一次、问题已持久化、另一任务仍能完成，以及执行器重启后在原任务交付。

要复验多轮工具调用，在安装固定版本 τ²-bench 的环境中执行 `python -X utf8 -I sdk/python/evals/tau2_lunima/run.py --smoke`。在 `target/tau2-bench/smoke/` 可查看两组对话轨迹和原生工具回执。真实模型评测覆盖官方航空文本域的全部 50 题，两组每题各跑两轮。[安装、真实模型命令和报告字段](sdk/python/docs/tau2.zh-CN.md)

Python 后端在应用生命周期内打开一个 `Runtime`，由同一事件循环上的多个请求协程并发调用。每次请求用已认证的用户上下文提交任务，取回编号即可返回。后续请求可按版本追加要求、取消，或按事件游标取回进展。多进程网站可以把同一数据库的任务路由给持有该运行时的进程。[Python SDK](sdk/python/README.zh-CN.md) · [异步客服示例](sdk/python/examples/support.py)

网站后端可直接依赖 `lunima-core`，推荐启用 `postgres-store`。例如，业务仓库与 Lunima 在同一父目录时，在业务项目的 `Cargo.toml` 中加入下面的依赖。

```toml
[dependencies]
lunima-core = { path = "../Lunima/crates/lunima-core", features = ["postgres-store"] }
```

Core 默认提供公共类型及模型、工具接口。启用存储后，可将自己的 `Model` 和 `Host` 交给 `Runtime::start`。Rust 调用线程各自打开 `Kernel::session` 提交、查询或取消任务。每个数据库同时允许一个活动调度器，`workers` 控制同时执行的任务数。等待用户或检查点会释放槽位，正在等待网络的同步模型或工具调用仍占一个槽位。入口能承载的请求量取决于宿主、存储和外部服务。[调度与控制](docs/adr/0003-agent-runtime.zh-CN.md) · [任务与检查点](docs/task-lifecycle.zh-CN.md#派发前检查点)

原来从 `lunima` 导入内核类型的 Rust 项目，可以保留依赖键 `lunima`，在依赖声明里指定 `package = "lunima-core"` 和所需的存储特性。使用本地宿主的代码改从 `lunima_local::executor`、`lunima_local::protocol` 或 `lunima_local::sample` 导入。

安装 Python wheel 后，运行 `python -I scripts/measure-runtime.py --report target/runtime-stability.json` 可在 SQLite 上复验长短任务混合执行、在途改口和取消、宿主重启。PostgreSQL 运行同一组负载，JSON 报告给出排队与控制回执的耗时分布。[负载说明和 PostgreSQL 命令](docs/coordination.zh-CN.md#测量持续并发)

安装 SDK 0.3.1 后，运行 `python -I scripts/measure-model-pressure.py --report target/model-pressure/sqlite.json`，可在两个模型调用进行时取消和改目标，并在限流冷却期间重启。报告按任务和目标版本关联 HTTP 请求与工具回执。PostgreSQL 可运行相同负载。另有一项 Windows 验收会通过已配置的模型发送四次合成请求，记录实际服务耗时。[复验命令与实测结果](sdk/python/docs/observability.zh-CN.md#慢模型调用与限流)

客服示例用一个执行槽处理两张工单。付款工单先询问用户遇到了什么情况，另一张工单在等待期间完成分类。把 `DATABASE_URL` 指向专用的 PostgreSQL 示例库，即可运行下面的命令。[示例源码](crates/lunima-core/examples/embedded.rs)

```powershell
cargo run --locked -p lunima-core --example embedded --features postgres-store
```

输出依次是第一张工单的问题、第二张的 `support` 和第一张收到退款说明后的 `billing`。宿主用已认证的会话、任务编号、目标版本和问题编号提交回复。当前接口是同步 Rust API，异步服务器应从阻塞工作线程调用，模型和工具等待期间释放数据库事务。[执行与存储约定](docs/adr/0001-local-runtime.zh-CN.md)

#### 一次性跟进

网站或桌面宿主可以把一次获准的跟进交给 Core。下例中的 `context` 来自已认证会话，`due_at_ms` 是宿主根据用户约定换算的 UTC 时间，`event_id` 在重试时复用。到期时运行时会在原会话创建任务，执行器停机期间错过的时间会在重启后补上。[触发与撤销约定](docs/task-lifecycle.zh-CN.md#一次性跟进)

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

撤销时传入同一会话、来源和事件编号调用 `cancel_follow_up`。用 `follow_up_status` 可以区分等待到期、已撤销和已触发，已触发的回执附原任务编号。SQLite 和 PostgreSQL 的验收会终止真实执行器进程，等到期后再启动另一个进程，并核对任务和工具调用次数。[验收用例](crates/lunima-core/tests/follow_ups.rs)

用户希望持续关注某个主题时，可通过 Python SDK 记录授权和静默时段。在安装了候选 wheel 的环境中运行 `python -I -m unittest discover -v -s sdk/python/tests -p test_initiative.py`，终端会输出通知、抑制和撤回测试结果。指南还提供真实模型评测与 Windows 升级的复验命令和报告路径。[受控主动联系](sdk/python/docs/initiative.zh-CN.md)

### 打开桌面版

Windows 用户可直接打开新版 `Lunima_*_x64-setup.exe`。首次安装可选择目录。检测到已安装的旧版时，点「更新」即可在原目录替换程序，继续使用之前的对话、草稿和加密连接配置。同版本安装包提供「修复」。

Windows 开发环境需要 Rust 1.92 或更新版本、MSVC C++ 构建工具、Node.js（本机验证为 20.19.6）和 WebView2 Runtime。在仓库根目录运行：

```powershell
./scripts/desktop.ps1
```

桌面版使用一体化标题栏和可收起的会话侧栏。拖动顶栏空白处可移动窗口，按 `Ctrl+K` 按名称或委托内容搜索会话。点击搜索框外部、右上角的关闭按钮或按 `Esc` 都能退出搜索。窗口右上角可切换深浅外观。

点会话右侧的「…」或右键点击标题，可以置顶、归档或删除整段对话。置顶对话排在最近对话上方。侧栏底部的「已归档」可查看和恢复会话，也可按标题搜索已归档的对话。归档后后台任务仍会继续。删除需要确认，并会清除整段聊天记录和保存在聊天中的附件。有任务在运行时，请先完成或停止任务。删除时也会清除「仅此对话」的记忆。工作区原文件、跨对话保存的偏好和已送到其他对话的内容各自保留。

#### 设置模型和连接

安装 Lunima 和腾讯官方 Python SDK 后，从仓库根目录执行 `python -I -m unittest discover -s examples/qq-botpy -v`，可在终端验证模拟群 @ 是否产生独立草稿，重启后重复事件是否沿用原任务。[示例宿主与安装方法](examples/qq-botpy/README.zh-CN.md)

点击窗口最左侧活动栏底部的齿轮打开设置。收起会话列表时齿轮仍可用。设置面板左侧切换分类，右侧编辑对应内容。

- **记忆**　使用支持原生工具调用的模型时，说「记住这件事」可让 Lunima 在当前会话保存偏好。要共享，说明「以后在我的其他桌面对话里也按这个来」。说「忘了刚才那条」可删除刚保存的记忆，指代不清时可选具体条目。Lunima 自己提议记住的信息，由你选择使用范围后再保存。在「设置 → 记忆」可查看、修订或忘记。手动入口也可给指定 QQ 账号保存运营偏好。
- **会话协作**　问「我有哪些桌面对话？」可查标题和任务状态。说「给预算会话发消息：下午好」，或在目标会话的「… → 复制会话链接」复制后粘到指令里。链接可直接定位当前工作区的会话。例如「〈会话链接〉和这个会话打个招呼」。目标唯一时直接投递，右侧气泡标明发往哪里，收件会话的左侧气泡标明来源。收件方可以用自己的已配置模型回话，回复也会出现在发起会话。打开回信后继续提问，输入框会沿用发起会话的模型。重名时可选择具体收件人。需要对方用自己的历史核对问题时，也可发送 `@「完整会话标题」 请核对这件事`。紧接着说「向他询问进展」，宿主可从已送达的消息确定对方。聊天中直接显示所做的动作，展开可核对回执。运行 `./scripts/desktop.ps1` 启动桌面版。用 `cargo test --locked -p lunima-local --test api_only owner_pasted_link_and_demonstrative_greet_and_receive_one_reply` 可复验链接紧接中文的原句，终端报告两边历史记录与回信断言。[桌面窗口验收](apps/desktop/tests/team.mjs)
- **上下文窗口**　输入框模型名旁的圆环随用量变色，悬停或用键盘聚焦即可查看用量，提示随明暗主题切换。默认 512K，已有会话保留先前设置的窗口大小。实际计量以供应商返回的输入 tokens 为准，缺少计量时显示估算，未发送草稿单独估算。旧消息超过发送预算时自动压缩，本地聊天原文仍可查看。模型服务自身的限制以其配置为准。运行 `./scripts/check.ps1 -Desktop` 可在 Windows WebView2 复验。
- **模型服务**　点「添加模型服务」，填写兼容 Chat Completions 的 API 基础地址和密钥。本机回环服务支持 HTTP 和免密钥连接。保存时默认从服务获取模型列表，也可选「手动填写」并逐行输入模型 ID。点发送按钮旁的模型名称可切换模型。所选服务会收到新消息和本会话近期交流。模型超时后，继续使用同一服务和模型追问，可以带回未获回复的原话以及你补充的澄清。新对话从空历史开始。
- **诊断日志**　遇到异常回复，打开「设置 → 诊断日志」，点任务编号查看这一轮的模型决策、插件调度和执行回执。QQ 收件箱查询的操作名是 `inbox.recent`。可以刷新或复制筛选后的记录。每个工作区的 `diagnostics.sqlite` 最多保存近七天的 2,000 条事件，字段包括操作名、状态、耗时和关联编号。日志从 0.6.2 开始记录，排查时无需提供聊天正文、密钥或联系人。
- **未送达的聊天草稿**　如果本轮第一次模型请求在进入 HTTP 阶段前连接失败，桌面端会把已提交的文字和附件放回当前窗口的空输入框。如果已经在编辑另一条草稿，可以在输入框清空后点击「恢复未送达的草稿」。旧记录只有失败回执时，可通过「复制到输入框」手动取回文字，原消息和回执仍可查看。准备好后请手动发送。运行 `./scripts/check.ps1 -Desktop`，可在真实 WebView2 中用本地服务分别复现 TLS 告警和 HTTP 504，结果输出到终端。[未送达草稿测试](apps/desktop/tests/chat-undelivered.mjs)
- **QQ 机器人**　验证插件凭据、选择回复模型并启用 WebSocket。要接收群里的 @，勾选「群聊 @机器人」，然后选具体的群或「接收并回复所有群里的 @机器人」。在桌面对话可以问「机器人见过哪些群」或「最近是谁 @ 了你」。给已知且已授权对象的普通文字可以直接发送。敏感操作在对话里点「允许执行」或「拒绝」，等待时也可以直接输入新的要求。本地加密收件箱保留最近七天内收到的消息，每个机器人最多 200 条。[接入步骤、群聊和验收命令](apps/desktop/qq-bot.zh-CN.md)
- **Gmail**　选择读取、整理或代发权限，点「使用 Google 账号登录」，在系统浏览器选择账号并同意授权。带有发行方客户端的安装包和已有配置均可直接登录。自建版本可在「自定义 OAuth 客户端」选择已启用 Gmail API 的桌面客户端 JSON。取消选择会留在 Gmail 设置，取消授权会保留此前的连接。发送邮件仍需核对收件人、主题和正文。[Google 桌面授权流程](https://developers.google.com/identity/protocols/oauth2/native-app) · [Gmail 权限范围](https://developers.google.com/workspace/gmail/api/auth/scopes)

你在桌面和 Lunima 私下商量如何运营 QQ 账号。「QQ 回复口吻」控制机器人对外的回复和代拟稿。勾选「让 Lunima 主动告诉我值得关注的 QQ 动态」后，即使没人交代任务，Lunima 在群里看到一个有意思的发现，也可以来和你聊。点铃铛里的消息就能看到来源，在原对话继续追问。按 QQ 接入文档运行 WebView2 验收会生成 `target/qq-inbox-qa/qq-owner-finding.png`。[接入与验收命令](apps/desktop/qq-bot.zh-CN.md)

连接密钥和 Google 令牌由 Windows 当前用户的 DPAPI 加密，保存在工作区的 `connections.sqlite`。聊天记录存入本地任务数据库。模型对话、QQ 和 Gmail 各自使用相应授权。Python 宿主可以按可信身份配置系统指令。[SDK 配置](sdk/python/docs/policies.zh-CN.md)

#### 多智能体与主动跟进

选好模型后，Lunima 可直接在对话中规划任务，按需请本任务的资料研究和复核助手分头工作。也可以为本轮指定已有对话。收件对话沿用自己的模型与历史，发起方收到这次问题的答复。任务进行时直接在同一输入框补充要求、回复问题，或说「目标改为……」「停止当前任务」。[对话控制与授权](docs/coordination.zh-CN.md)

协作问题、分工及后续步骤由已配置的模型根据当前对话和协作者的实际回执决定。升级前使用旧示例生成的对话和文件可以继续查看，未结束的旧任务可以停止。

左侧铃铛打开「通知与跟进」。可以按本地时间安排或撤销一次跟进。勾选「允许本轮主动安排一次后续对话」后，主智能体也可以决定是否跟进。到期后 Lunima 在新对话中发起消息，执行器停机期间错过的时间会在重启后补上。在通知中心打开消息会定位到对应对话。开启「后台显示 Windows 通知」后，执行器可在窗口切到后台或关闭后发出系统通知，窗口在前台时使用应用内通知。Windows 的通知设置决定横幅是否可见。

OpenCode Go 的 DeepSeek V4.1 Flash 使用基础地址 `https://opencode.ai/inference/go/openai/v1`，模型 ID 为 `deepseek-v4.1-flash`。Lunima 为同一对话发送稳定的会话标识。若该模型被工作区的地域策略拦截，可在 OpenCode 控制台查看「Settings → Privacy → Regions」中是否允许 Global。[OpenCode Go 官方说明](https://opencode.ai/docs/console/go/)

在两个对话各发一项耗时请求。两次调用都在进行时，在其中一个对话发 `？` 可以查看当前查实的进度；取消其中一项，另一项仍能交付。模型服务开始流式输出后，普通对话和启用工具的对话都会逐段显示面向你的正文。在 Windows 运行 `./scripts/check.ps1 -Desktop`，会在真实 WebView2 窗口用可控端点复验，并将结果输出到终端。[桌面并行验收](apps/desktop/tests/parallel.mjs)

默认工作区在 `%LOCALAPPDATA%\dev.lunima.desktop\workspace`。私稿在 `drafts/`，已确认的副本在 `shared/`。也可以用 `./scripts/desktop.ps1 -Workspace D:\LunimaTrial` 指定独立目录。客户端和执行进程使用同一个可执行文件，无需单独启动服务。桌面对话框的样式改编自[泠月喵对话框](https://github.com/BigLeopardCat/saudade-blog-agent/blob/68dcf64dc125a905e8bb06ead64852d40eb566ee/frontend/public/live2d-widgets/chat-ui.css)。

把鼠标移到会话侧栏右缘拖动，或用 Tab 聚焦分隔线后按左右方向键调整。Home 和 End 跳到当前窗口允许的最窄和最宽位置，工作区会记住宽度。设置面板居中，宽高随窗口缩小，分别限制在 900 和 680 CSS 像素内。切换分类时面板尺寸保持一致，分类与内容可以各自滚动。「设置 → 关于 Lunima」显示桌面安装包及内置组件的构建版本。目前界面会显示更新源尚未配置。运行 `./scripts/check.ps1 -Desktop` 可在 Windows WebView2 复验，终端中的 `desktopLayout` 记录会话侧栏、竖屏、超宽屏、常规视口、矮视口下的设置尺寸及系统窗口边界。若在仓库根目录设置 `$env:LUNIMA_SCREENSHOTS = Join-Path (Get-Location) 'target/desktop-layout'` 再运行，可在该目录查看 `settings-layout-*.png`。[桌面布局验收](apps/desktop/tests/layout.mjs)

| 能力 | 用户应能观察到什么 |
| --- | --- |
| 异步执行 | 接到任务即返回编号。只要执行节点在线，关掉客户端后，已获准的工作仍可推进 |
| 记住委托 | 重连后能看到当前目标、已完成的步骤和最后一个待解决的问题 |
| 并行与自主协调 | 独立任务和同一目标中互不依赖的步骤能同时推进。某项工作等人回复时，其他工作仍可交付 |
| 动态调整 | 新证据或工具失败时，内核能调整子目标、依赖和顺序。用户改优先级后能看见下一步安排及在途动作的去向 |
| 多对话沟通 | 同一项任务能在获准的多个对话中持续，内核能主动去对应对话求证，把回复接回原任务。不同委托各自找到正确的收件方 |
| 变更与取消 | 任务途中可以改要求或撤回。用户能分清新指令何时收到、何时生效，以及此前哪些动作已经发生 |
| 有分寸地行动 | 内核可以在授权范围内调整步骤。遇到新的接收方、新的可访问资源或需要用户取舍的目标冲突时，把决定交还给用户 |
| 可检查的交付 | 重要进展、待决定事项和完成结果可由宿主呈现。结果附可打开的产物或可核对的回执 |

### 使用 DeepSeek 搜索和读取网页

网页工具默认关闭。启动桌面应用，在模型服务设置中保存 `https://api.deepseek.com/v1` 和该官方服务的 API Key，再编辑这项服务，勾选「允许工作区使用此服务搜索和读取网页」。新对话轮次即可发现 `deepseek_web` 的 `search` 和 `fetch`，聊天模型可以使用其他已配置的服务。DeepSeek 接收搜索词或目标网址。搜索默认返回五条来源摘要，最多十条。读取返回网址、标题及最多 12,000 字符的 Markdown，并标明是否截断。

两项独立 API 均由 DeepSeek 执行。按 2026-11-25 查到的官方价格，成功且有结果的请求每千次 0.75 美元。丢失回执时，Lunima 会要求核对供应商记录。关闭开关或更换密钥后，旧任务须重新取得授权。[DeepSeek 搜索与抓取文档及价格](https://api-docs.deepseek.com/guides/search/)

在 Windows 仓库根目录运行 `cargo test --locked -p lunima-desktop metered_web_tools_`。回环测试使用临时凭据，核对实际 HTTP 请求、两种回执、网址来源、内容截断与停用授权，结果打印在终端。

### 在桌面对话里处理本地文件

在 Windows 用 `./scripts/desktop.ps1` 启动。侧栏打开文件夹，点 **设为此对话的工作目录**，然后发一条文字要求，例如「读项目笔记并整理成 摘要.md」。Lunima 可以列目录、分段读取文本、代码、PDF、DOCX 和 XLSX 的摘录，并在目录顶层新建 UTF-8 的 Markdown 或 TXT 文件。确认卡展示文件名和正文；批准后才写入，遇到同名文件会保留原文件。

授权按对话保存。发出首条消息、建立会话后，重启仍可使用。「工作目录」旁的 × 可以撤销授权。更换授权、归档或删除会话后，原授权下的待执行操作失效。「关闭文件夹」只收起文件浏览器。在 Windows 运行 `./scripts/check.ps1 -Desktop`，终端会报告使用回环模型、真实 WebView2 及文件系统的复验结果。[桌面文件验收](apps/desktop/tests/attachments.mjs)

### 从聊天执行本机命令

在 Windows 安装桌面版，或在仓库运行 `./scripts/desktop.ps1`。打开项目文件夹，点 **设为此对话的工作目录**，勾选 **允许提议 PowerShell 命令**。例如，装有 Git 时可以说「在这里运行 Git，列出还没提交的改动并解释结果」。

确认卡会显示完整的 PowerShell 命令和起始目录。点批准后，命令以当前 Windows 用户的权限运行，也能访问工作目录以外的文件和程序。每次执行都会新开一个非交互式 Shell，单次限时两分钟。若需要外部程序的原始退出码，命令末尾可写 `exit $LASTEXITCODE`。展开这一轮的 PowerShell 动作可以查看退出码、标准输出和标准错误，过长的输出会截断。取消任务或撤回命令授权会终止正在运行的进程树，已经写入磁盘的更改可能保留。

在 Windows 的仓库根目录运行 `./scripts/check.ps1 -Desktop` 可复验。从真实聊天提交命令，对照批准前后的磁盘文件，读取两路输出，再拒绝另一条命令，结果显示在终端。[桌面验收用例](apps/desktop/tests/attachments.mjs)

### 把网页资料整理成本地文档

Windows 需安装 Edge 和带 npm 的 Node.js。在仓库根目录运行下面的命令。脚本首次运行时下载固定版本的微软 Playwright MCP，使用独立的无界面 Edge 配置，并打印本机服务地址和获准网站。使用期间保持终端打开。安装包也在安装目录的 `browser/` 中提供同一份脚本和配置。

```powershell
./apps/desktop/start-browser.ps1 -Origin https://example.org
```

从目标对话打开 **设置 → 浏览器工具**，填入终端显示的地址和网站来源并保存。在同一对话授权工作目录后，可以说「读 https://example.org/ ，把网页标题和来源整理到 来源笔记.md」。确认预览后才创建文件。浏览器读取指定网址主文档中有长度上限的可见文字，配置中已关闭网站 JavaScript 和文件下载。遇到网址跳转时，要用授权来源内的最终网址重新发起读取。新对话发出首条消息后，浏览器授权可跨重启保留。撤销授权或归档对话会使原授权失效。

构建 release 后，在仓库根目录运行下面的命令，可以用真实 Edge、本机临时网页和回环模型复验。测试会打印实际生成的文档路径。[Windows 验收脚本](apps/desktop/tests/playwright-mcp.mjs) · [Playwright MCP](https://github.com/microsoft/playwright-mcp)

```powershell
npm install --prefix target/playwright-mcp-acceptance --ignore-scripts --no-audit --no-fund --save-exact @playwright/mcp@0.0.86
node apps/desktop/tests/playwright-mcp.mjs
```

### 核对并提交网页表单

按上节方式为目标网站启动浏览器服务。在目标对话的 **设置 → 浏览器工具** 中勾选 **允许填写和提交表单** 并保存。已有的网站授权升级后仍然只读。可以说「打开这个反馈页，把主题填为『营业时间』，留言填『周日几点开门？』，先给我看再提交」，并附上表单的网址。

Lunima 可识别和填写一个静态 HTML 表单中的普通文本框和多行文本框。卡片会展示网页地址、实际提交地址以及每个字段的完整值。点 **确认提交表单** 后，宿主会再核对刚才填好的页面，按浏览器编码的字段发送一次 POST，不携带 Cookie 或认证头。点 **拒绝提交表单** 不会发出请求。网站直接返回 HTML 时，Lunima 核对 HTTP 状态、网址和可见回执文字；业务是否办成以网站实际回执为准。当前支持范围不含登录、上传、隐藏字段和依赖跳转的表单。

未提交的浏览器草稿有效期十分钟，绑定生成它的任务及目标版本。过期或执行器重启后，可以发一条新要求，让 Lunima 重新准备并展示预览。如果请求已经发出但回执丢失，应先核对网站记录。按上节安装固定版本的 MCP 后，运行 `node apps/desktop/tests/playwright-mcp.mjs` 可实测聊天框内批准与拒绝的效果，运行 `node apps/desktop/tests/playwright-form-dom.mjs` 可复验字段变化、跳转和丢回执，结果输出在终端。

## 内核和宿主各负责什么

内核负责任务执行、目标修订、恢复，以及在调用工具前核对授权。宿主提供用户身份、可用工具、允许访问的资源与交互界面，并在工具执行处落实相应权限。用户可以把一个目标托付给内核，新增权限仍由用户或宿主授予。

在同一项委托里，用户可以问「你为什么这么判断」，得到与原始材料和当时要求对应的回答。任务的工作记录用于这次委托。跨任务复用偏好时，用户需要能看见、纠正和清除这些记录。

Core 可以保存版本化计划、工具回执和具体等待原因。宿主按话题授权后，同一个 Agent 在新对话中可以读取用户明确保存的偏好。后台调查可以安静结束，有证据且获得通知授权的新发现才进入收件箱。[Agent 运行时设计](docs/adr/0003-agent-runtime.zh-CN.md) · [协作验收](docs/coordination.zh-CN.md#怎样在本地验收) · [首个长期记忆用例](docs/roadmap.zh-CN.md#首个长期记忆用例)

同一段模型对话正在执行时，可以直接输入追加要求，也可以改目标。Lunima 会先在原对话确认哪条要求已生效、还有哪些工作在途。追加保留未完成的协作分支，替换会撤回旧分支。有空闲执行槽时，新版对话可以在旧模型请求返回前继续。[同一对话的运行约定](docs/adr/0003-agent-runtime.zh-CN.md#同一对话怎样接新要求)

Windows 桌面的左侧面板可以打开本地文件夹。普通模型对话支持粘贴 PNG、JPEG 截图或选择附件，使用支持视觉输入的模型可直接读图。文本和代码保留行号。随附的可选文档插件读取 PDF 的文字层、DOCX 正文段落与表格、XLSX 的工作表与单元格。只有选择并发送的文件才进入该轮模型请求。[文件读取接口](crates/lunima-attachment-api) · [文档读取插件](crates/lunima-document-plugin)

## 在本地开始开发

需要 Rust 1.92 或更新的工具链及 C 编译环境（SQLite 随程序编译，无需单独安装数据库）。首次构建需要下载 Cargo 依赖；之后固定模型演示不访问模型服务。

在 Windows PowerShell 里一键复验：

```powershell
./scripts/demo.ps1
```

脚本编译后在新的系统临时目录启动执行进程。提交客户端退出后，脚本用同一任务编号重新查询，并核对重复提交回执、快照和最后一条事件。成功时终端显示 `Status: completed`、事件数、游标、草稿路径和全文。打开 `Draft` 指向的 Markdown 文件，四条相对链接可跳到本次运行的材料小节。`snapshot.json`、`events.json`、`materials/`、`drafts/` 和数据库都保留在打印的工作目录中。脚本结束时停止执行进程。

手动运行时，在第一个终端执行：

```powershell
cargo build --locked
./target/debug/lunima --workspace .lunima demo-serve
```

在第二个终端提交，记下返回的 `task` 后即可关闭第二个终端。稍后重新打开终端，使用原编号查询：

```powershell
./target/debug/lunima --workspace .lunima submit --command-id compare-001
./target/debug/lunima --workspace .lunima show <task>
./target/debug/lunima --workspace .lunima events <task> --after 0
```

`show` 的 `artifact` 是实际草稿的绝对路径，`cursor` 是与状态快照一致的事件序号。将它传给 `events --after` 可以补取后续事件。重发同一 `command-id` 返回原任务，新的独立委托应换一个编号。关闭客户端后执行可继续，关闭执行进程后用相同工作目录重新运行 `demo-serve`。Linux/macOS 使用 `target/debug/lunima`，其余命令相同。

日常开发可以一次运行格式、Clippy 和测试检查。

```powershell
./scripts/check.ps1
```

提交格式、各模块的实现约定、测试分层及对应的 Cargo 命令见[贡献指南](CONTRIBUTING.zh-CN.md)。当前可演示的功能及恢复边界见[原型约定](docs/adr/0002-first-chain.zh-CN.md)。

### 在写入前修改或取消

保持前面的执行进程运行。在仓库根目录用 PowerShell 7 提交一项带暂停点的任务。`show` 返回 `waiting` 时，固定模型已提出含费用的草稿，执行进程正在等客户端放行。此时可以关闭终端，记下任务编号后再连接。

```powershell
$cli = './target/debug/lunima'
$runId = [guid]::NewGuid().ToString()
$task = (& $cli submit --command-id "$runId-submit" --pause-before-write | ConvertFrom-Json).task
& $cli show $task
```

看到 `waiting` 后，在同一任务把目标改为只比较离线能力。修订回执中的 `version` 应为 2。放行后用 `show` 查询到 `completed`，打开 `artifact` 中的路径，能看到甲的离线行为、乙的已知条件和待确认项，以及两条来源。

```powershell
& $cli revise $task --version 1 --command-id "$runId-edit" --goal offline-only
& $cli release $task --version 2 --command-id "$runId-release"
& $cli show $task
```

要验收取消，重新执行第一段创建另一项任务，等它进入 `waiting`，再运行下面的命令。两次回执都显示 `cancelled`，这项任务的草稿数为零。

```powershell
& $cli cancel $task --version 1 --command-id "$runId-stop"
& $cli release $task --version 1 --command-id "$runId-release"
& $cli events $task
```

`--version` 填客户端上次看到的目标版本，`--command-id` 在重试同一指令时复用。[写入前控制约定](docs/task-lifecycle.zh-CN.md#派发前检查点)

### 写入后中断与恢复

运行 `cargo test --locked --test recovery` 可复验真实执行进程在草稿写完、SQLite 尚缺回执时被终止的场景。重启后，内核按原操作编号查询工具。查到原稿便关联它并完成任务；如果查询超时且重试可能重复写入，任务显示「结果待核实」，保留编号和证据。即使再次重启，这项写入也会继续等待。回执服务恢复后，运行 `lunima recheck <task> --operation <operation>` 核对原结果。[恢复用例](crates/lunima-local/tests/recovery.rs)

- [首个任务与验收](docs/first-workflow.zh-CN.md) 给出两份输入、改口前后的预期草稿，以及可重复的故障场景。
- [任务运行约定](docs/task-lifecycle.zh-CN.md) 定义提交回执、目标修订、取消和工具结果在什么时刻生效。
- [并行协调与多对话验收](docs/coordination.zh-CN.md) 给出两项委托、三个对话和可复现的调度、路由、恢复检查。
- [本地执行与存储的技术提案](docs/adr/0001-local-runtime.zh-CN.md) 记录内核、执行进程、宿主的分工，以及何时重新评估单机方案。
