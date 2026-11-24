# 主动联系的授权与回执

[English](initiative.md) · 简体中文

宿主可以记录用户希望关注的主题，在有新数据时发起检查，把有价值的发现发到原对话。宿主负责身份认证、记录用户选择并提供研究工具。模型可以在排期检查中判断证据，可信宿主也可以直接提交已经取得的证据。Core 在写入收件箱事件时核验授权和依据。

## 保存关注主题

每项关注绑定租户、用户、对话、智能体和主题。展示编辑表单前先读取当前版本，保存时传入同一版本，避免覆盖用户后来的决定。

```python
from lunima import ContactPolicy, Grant, Interest, QuietHours

current = await runtime.interest(context, "remote-roles")
saved = await runtime.set_interest(
    context,
    "remote-roles",
    Interest(
        "从公开目录查找新发布、支持欧洲时段的远程工程岗位。",
        [Grant("directory.read", "public")],
        ContactPolicy(
            minimum_interval_ms=86_400_000,
            quiet_hours=QuietHours(22 * 60, 7 * 60, utc_offset_minutes=120),
        ),
    ),
    expected_revision=current["revision"],
)
await runtime.schedule_interest(
    context,
    "remote-roles",
    revision=saved["revision"],
    event_id="directory-update-481",
    due_at_ms=due_at_ms,
)
```

使用稳定的事件编号，时间以 UTC Unix 毫秒表示。按原版本和原到期时间重试会返回同一事件的回执。宿主错过到期时间后重启会补跑。静默时段采用固定 UTC 偏移，含起始分钟，不含结束分钟。使用 IANA 时区的宿主需要在夏令时切换时更新偏移。授予检查所需的具体只读能力。后台检查无法派发声明为写入的工具或直接调用保留的 `conversation.notify` 权限。回调的实际副作用由宿主负责，包括未声明读写类型的工具。

模型先读取信息源。没有值得联系的变化时返回 `Decision.conclude()`。有依据时可返回 `Decision.conclude(finding="listing-481-v2", message="该职位新增了欧洲班次。", observation=0)`。观察索引必须来自当前任务版本。应为发现分配稳定编号。Core 还会比较来源工具、资源和返回内容的完整字节，因此换一条查询获得相同证据也只通知一次。工具返回内容中的查询时间等易变字段可由宿主归一化。

## 记录宿主已经取得的证据

从 SDK 0.3.2 和 Core 0.4.2 起，可信宿主可以记录来自已认证来源事件或宿主已完成读取的证据。宿主用已认证的租户、用户、对话和智能体构造 `Context`，并传入当前关注版本和稳定的事件编号。观察的工具和资源必须与已保存的一项授权完全一致。若宿主已为同一关注安排另一项检查，为本次检查使用不同的事件编号。

```python
receipt = await runtime.record_interest_observation(
    context,
    "remote-roles",
    revision=saved["revision"],
    event_id="directory-update-482",
    observation={
        "action": {
            "tool": "directory.read",
            "resource": "public",
            "input": "listing 482",
        },
        "output": "岗位 482 新增了欧洲班次。",
    },
    finding={
        "key": "listing-482-v2",
        "message": "岗位 482 现在支持欧洲时段。",
        "observation": 0,
    },
)
```

这个宿主接口接收一条 `Observation` 和可选的 `Finding`。在发现中填写 `observation=0` 引用传入的证据。省略发现时，记录私下结束的 `no_finding` 裁定。Core 在同一个事务内完成检查、保存回执，并应用排期检查使用的去重、静默时段和联系间隔规则。整个过程不调用模型或工具。该方法供可信应用使用，没有模型或 MCP 工具入口。

原样重试会返回相同的回执和任务，重启或撤回授权后仍可查询。若事件编号相同，但版本、观察或发现有变化，会抛出 `Conflict`。新事件要求传入版本对应的授权仍然有效。

## 查询或撤回

```python
receipt = await runtime.contact_receipt(context, "remote-roles", "directory-update-481")
await runtime.set_interest(context, "remote-roles", None, expected_revision=saved["revision"])
```

回执记载任务、关注版本、裁定时间和所用观察索引。执行期间返回事件或任务状态。结束后记录 `published`（已通知）、`no_finding`（无发现）、`duplicate_evidence`（证据重复）、`duplicate_finding`（发现编号重复）、`quiet_hours`（静默期）或 `minimum_interval`（联系间隔不足）。本次受抑制的检查会私下结束，后续事件可以再次检查。撤回时未完成的检查记为 `revoked`，编辑授权时记为 `policy_changed`。已发布的事件保留原回执。单独取消事件记为 `cancelled`。回调已经在运行时，撤回仍能阻止其结果发布。

`Runtime.inbox(context)` 返回当前租户内该用户各个对话的收件箱。每个 `finding_published` 事件都标明来源对话与智能体。是否发送系统通知或向第三方投递由宿主决定。Rust 在 `Kernel` 上提供相同操作，包括 `record_interest_observation`。从 Rust 排期或修改授权后，调用调度器的 `wake_follow_ups()`。

## 复验

在装有候选 wheel 的环境中，从仓库根目录运行契约测试。

```console
python -I -m unittest discover -v -s sdk/python/tests -p test_initiative.py
```

默认使用临时 SQLite。将 `LUNIMA_TEST_DATABASE_URL` 指向隔离 PostgreSQL 数据库即可测试同一套宿主 API。终端输出用例名称、结果和耗时。

在 Windows 的 Visual Studio 开发者终端中，用获准的本地桌面配置运行真实模型样例。测试通过桌面模型服务的 HTTP 通道发送合成材料，报告记录模型的判断和来源。

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target) 'initiative-eval/controlled-contact.json'
cargo test --locked -p lunima-desktop assess_controlled_contact -- --ignored
```

五个用例分别覆盖目的地不明、交付期限冲突、新出现的已核实岗位、重复证据和撤回授权。离线契约测试执行实际发布与抑制，真实模型样例评价所选模型在这五项任务上的判断。

验证 Windows 原位升级须保留上一发行版渲染好的 NSIS 目录、桌面二进制及已安装 wheel。提交 `12a42835c6a712662363b72acd369c4d290511d7` 包含 0.6.2 基线。在独立检出的基线仓库中进入 `apps/desktop` 运行 `npm run desktop:package`，即可得到 `target/release/nsis/x64` 和 `target/release/lunima-desktop.exe`。在当前仓库执行同样的打包命令生成候选，以实际基线路径从仓库根目录启动隔离升级测试。

```powershell
./apps/desktop/tests/upgrade.ps1 -PreviousSource ./target/upgrade-from-0.6.2/x64 -PreviousBinary ./target/upgrade-from-0.6.2/lunima-desktop.exe -PreviousSdkPython ./target/qq-acceptance-sdk/Scripts/python.exe -Report ./target/initiative-eval/desktop-upgrade.json
```

旧 wheel 在临时工作区设置审批规则，旧桌面提交三项独立任务。安装程序替换运行中的执行器后，新桌面回答原来的待补充问题，批准并执行一次原有动作，并核验一笔应用结果已写入、HTTP 回执丢失的模拟计费请求。测试从服务方账本检查扣费次数，同时检查对话、模型、连接配置与安装目录。
