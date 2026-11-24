# 观察任务轨迹

[English](observability.md) · 简体中文

宿主可以用 `Task.trace()` 查看任务的状态变化，关联工具派发与回执，并确认迟到回执所属的版本。SQLite 和 PostgreSQL 都将轨迹元数据与对应事件一起持久化。调用方通过已认证用户的 `Context` 打开任务。租户、主体、对话和智能体四个标识必须全部匹配，越界读取会得到 `NotFound`。

## 一行轨迹包含什么

| 字段 | 含义 |
| --- | --- |
| `task` | 任务 ID。同一任务的所有轨迹行可按此归集。 |
| `sequence` | 此任务内持久化的事件序号。按升序返回，适合排序、去重和保存读取位置。 |
| `kind` | 事件类型，如 `dispatched`、`progress`、`observed` 或 `completed`。 |
| `occurred_at_ms` | 数据库记录事件时的 Unix 毫秒时间，可为空。同一毫秒内可能有多条记录。 |
| `version` | 产生该事件的任务版本，可为空。旧工具在目标变更后返回时，回执仍记录原操作所属的版本。 |
| `operation` | 与本行关联的操作 ID。普通任务状态事件及缺少关联信息的历史行取 `None`。 |

诊断行只含表中的六个字段。目标、输入、工具名、工具参数、回执正文、进度文本、审批者和模型输出留在各自有权限的业务接口中。宿主导出指标时可以按 `kind` 聚合。排查单次工具操作时，在该任务内按 `operation` 找到整组轨迹即可。

例如，需要人工批准的调用会经历 `action_approval_requested`、`action_approved`、`dispatched` 和 `observed`，期间工具上报的 `progress` 也携带同一个操作 ID。收到审批请求时，工具还在等待决定。`observed` 表示内核已记录该操作的回执，任务是否交付要看对应版本的任务状态。

## 在重启后接着读

`after` 是已经处理完的最后一个序号，首页传 `0`。`limit` 默认为 `100`，可取 `1` 到 `200`。每页只包含大于 `after` 的记录，空页表示读到了此刻的末尾。以下辅助函数把一项任务当前已有的轨迹交给宿主消费。

```python
async def export_available(runtime, context, task_id, cursor, consume_page):
    task = runtime.task(context, task_id)
    while rows := await task.trace(after=cursor, limit=100):
        await consume_page(rows)
        cursor = rows[-1]["sequence"]
    return cursor
```

宿主应在消费成功后持久化游标，并按 `(task, sequence)` 去重。重启后用原来的上下文和任务 ID 恢复。跨任务的 `sequence` 互相独立。数据库时钟可能出现相同读数或发生校时，请用 `sequence` 排列同一任务的事件。

启用了跨版本重叠的只读工具可能在新版本 `completed` 之后返回。此时继续从已保存游标读取，会收到旧版本的 `observed`。`Task.stream()` 面向需要事件正文的交互界面，在任务结束且已读完当前事件时退出。需要追踪迟到回执的宿主可稍后再次调用 `trace()`。

升级旧数据库时，原有事件保留 `task`、`sequence` 和 `kind`。旧表未记录的时间、版本和操作 ID 在这些历史行中返回 `None`。升级后的新事件会写入时间和版本，并在有关联操作时写入 `operation`。导出器可把缺失值保留为空，避免把迁移时间误当成执行时间。

## 排查首个工具迟迟未派发

`await runtime.metrics()` 对一个调度器所有者采样。统计量涵盖同一数据库的所有上下文，适合通过宿主管理员的指标入口读取。要查看某个目标，通过已认证任务调用 `await task.timing()`。改目标后可传 `version=1` 查看旧版本。

| 采样字段 | 含义 |
| --- | --- |
| `workers`、`occupied_slots`、`queued` | 配置的槽数、已被执行器认领的目标版本数、可运行且待认领的版本数。暂停的任务在满足恢复条件后进入可运行统计。采样期间工作持续进行。 |
| `model_slots`、`tool_slots` | 此刻正在执行模型回调、工具执行回调的槽数。其余已占用的槽可能在核对回执、校验提案或提交状态变更。 |
| `model_calls`、`tool_calls`、`model_time_ms`、`tool_time_ms` | 调度器启动后已返回的回调数量（含出错）以及按单调时钟计算的累计耗时。并行回调的时长相加。经过核实的工具重试会增加实际调用次数。 |

以下片段在已打开运行时、已认证任务的宿主中执行。

```python
capacity = await runtime.metrics()
first = await task.timing()
if first["worker_started_at_ms"] is None and capacity["queued"]:
    print("待认领", capacity["queued"], "已占用槽数", capacity["occupied_slots"])
if first["model_outcome"] == "timeout":
    print("首次模型回调超时，耗时", first["model_elapsed_ms"], "毫秒")
```

| 持久化时间点 | 如何解释 |
| --- | --- |
| `admitted_at_ms` → `worker_started_at_ms` | 接受或更改目标，到执行器首次从数据库读取该目标版本。结合槽位和队列深度查看排队情况。若改目标后须先核实旧回执，这段时间也可能包含等待。 |
| `worker_started_at_ms` → `model_started_at_ms` | 执行器首次开始读取此版本，到首次进入模型回调。包含读取持久化任务快照和回调前的恢复或等待，可结合任务轨迹细分。 |
| `model_elapsed_ms`、`model_outcome` | 首次模型回调按单调时钟计算的时长。返回决策记为 `returned`，显式上报 `ModelRateLimited` 记为 `rate_limited`，Python 的 `TimeoutError` 或 Rust I/O 的 `TimedOut` 记为 `timeout`，其他异常记为 `error`。耗时包含 SDK 传输、上下文组装和模型适配器的工作。 |
| `model_finished_at_ms` → `dispatched_at_ms` | 首次模型返回到首个工具派发提交。期间可能有后续模型轮次、校验、审批及其他任务等待。 |
| `dispatched_at_ms` → `observed_at_ms` | 首次派发至对应操作回执入库。迟到或经核实找回的回执仍归原目标版本。 |

时间点均来自数据库时钟。缺少的时间点取 `None`。例如模型可以先追问用户，仅有模型调用记录。进程在首个回调中退出时，开始时刻会保留，结果仍标为未知。升级时保留已有的事件时间，旧版本未采集的模型时间留空。单任务时间接口只返回版本、时间点、耗时和结果分类。

## 对任务设置执行限额

```python
from lunima import ExecutionLimits

task = await runtime.submit(
    context,
    goal,
    grants=grants,
    limits=ExecutionLimits(max_tool_calls=2, deadline_ms=deadline_utc_ms),
    command_id=stable_submission_id,
)
# 宿主可在授权后替换当前目标版本的策略。
await task.set_limits(ExecutionLimits(max_tool_calls=3), version=1, command_id=change_id)
```

两项限额都可省略。`deadline_ms` 使用 Unix 毫秒绝对时间，在准入新的模型回调和工具派发前检查。已准入的调用可以返回。宿主可为提供方配置超时来限定在途耗时。`max_tool_calls` 按同一任务跨目标版本的不同已提交操作 ID 计数，包含在途操作。设为零时模型仍可做决策，新的工具派发会暂停。结果核实仍可读取原回执。已核实可重试的操作复用原 ID，再次检查截止时间。独立创建的任务各自计数。

达到限额时，任务的 `waiting_on` 会包含 `kind="execution_limit"`，`reason` 为 `deadline` 或 `max_tool_calls`，并释放执行槽。`set_limits` 替换两个字段，检查当前目标版本，将命令回执持久化。放宽策略后，已满足其他等待条件的工作会恢复。取消会停止后续派发，修改目标会按已有策略重新判断，已用次数仍保留。用原命令 ID 重试提交时，核对首次提交的限额。

Rust 宿主可向 `Scheduler::metrics(&session)` 传入同一数据库的会话，并使用 `Kernel::first_dispatch_timing_in_context`、`Kernel::submit_limited_in_context` 和 `Control::SetLimits`。原有提交入口默认无限额。

安装候选 wheel 后，在仓库根目录运行下面的命令。混合负载会把各阶段耗时分布和回执核验结果写入指定报告文件。将 `<postgres-bin-directory>` 换成本机 PostgreSQL 程序目录，即可在隔离集群复验。

```console
python -I -m unittest discover -s sdk/python/tests -p test_runtime_metrics.py -v
python -I scripts/measure-runtime.py --workers 2 --windows 2 8 --tasks 32 --report target/runtime-stages-sqlite.json
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --measure-runtime --workers 2 --windows 2 8 --tasks 32 --report target/runtime-stages-postgres.json
```

2026-11-24 在 Windows 调试版 wheel 上运行了这组负载。配置为两个执行槽、确定性模型、10 或 120 毫秒的工具等待。每组都交付 28 项、按计划取消 4 项，实测工具峰值并行为 2。下表为毫秒 P95，各列分别计算。

| 存储 | 客户端窗口 | 准入至首次派发 | 准入至执行器 | 执行器至模型 | 首次模型回调 | 模型返回至派发 |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| SQLite | 2 | 66 | 14 | 49 | 9 | 5 |
| SQLite | 8 | 260 | 252 | 37 | 27 | 4 |
| 本机 PostgreSQL | 2 | 55 | 12 | 22 | 19 | 13 |
| 本机 PostgreSQL | 8 | 459 | 406 | 16 | 60 | 11 |

八个客户端并发时，两种存储的延迟都主要出现在工作槽首次读取任务前。这次结果解释了该宿主上的排队现象。若要判断是否调整公平性，还需要能识别某类任务反复排不上槽位的负载。

## 慢模型调用与限流

服务商明确因限流拒绝请求时，Python 模型适配器可以抛出 `lunima.ModelRateLimited("provider rate limit reached")`，Rust 模型适配器可以返回 `lunima_core::ModelRateLimited(String)`。Core 0.4.1 和 SDK 0.3.1 支持这项分类，旧记录保留原有值。异常直接上抛时，当前目标版本在派发工具前失败。时间线只记录分类和耗时。

如果宿主允许重试只读规划请求，可以根据服务商的 `Retry-After` 返回 `Decision.wait_until(key, due_at_ms)`。将重试额度记在计划中，或在安排下一次冷却前检查本目标版本的 `view.get("timers", [])`。回调返回等待决策时，首次回调记为 `returned`。按任务 ID 和目标版本关联后续的上游请求，即可还原整个过程。`Retry-After` 是可选响应头，值可以是秒数或 HTTP 日期，此处测试使用秒数。[HTTP 429](https://www.rfc-editor.org/rfc/rfc6585.html#section-4) · [Retry-After](https://www.rfc-editor.org/rfc/rfc9110.html#section-10.2.3)

安装 wheel 后，在仓库根目录执行以下命令可用同一组 HTTP 请求验证两种存储。JSON 报告包含上游请求、控制回执、首次派发各阶段时间及工具操作 ID。

```console
python -I scripts/measure-model-pressure.py --report target/model-pressure/sqlite.json
python -I scripts/test-postgres.py --bin <postgres-bin-directory> --measure-model-pressure --report target/model-pressure/postgres.json
```

第三个任务入队后，回环服务将前两次模型请求挂起一秒。取消和改目标都在请求返回前得到确认。取消后迟到的 200 和改目标后迟到的 429 均未派发工具。切到单槽后，另一对话能在五秒冷却期间交付。跨过期限重启运行时，临时限流任务共发出两次 HTTP 请求，取得一个工具回执。持续限流任务在第二次请求后结束，工具调用为零。下表为 Windows 调试版 wheel 的单次观测。

| 存储 | 取消确认 | 改目标确认 | 独立任务入队至取得槽位 | 独立任务首次模型回调 |
| --- | ---: | ---: | ---: | ---: |
| SQLite | 10 ms | 20 ms | 1,037 ms | 15 ms |
| 本机 PostgreSQL 17.12 | 23 ms | 45 ms | 1,083 ms | 25 ms |

在 Windows 的 Visual Studio 开发者终端中，可使用桌面端已授权的模型配置复验真实服务。验收宿主在临时 SQLite 运行时中，将桌面 HTTP 适配器接为 Core 的 `Model`，最多发送四次合成请求，记录耗时、HTTP 状态码和回执数。桌面对话本身通过 `model.reply` 或 `model.plan` 工具调用模型，传输耗时见 `model_transport` 日志。

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path $PWD 'target/model-pressure/live.json'
cargo test --locked -p lunima-desktop assess_live_model_pressure -- --ignored
```

2026 年 11 月 24 日，四次真实请求均返回 HTTP 200。从发起请求到收到响应头，两次请求实际重叠 7.251 秒。取消在 300 毫秒后确认，改目标在 223 毫秒后确认，两次确认均早于各自的上游响应。独立对话拿到工具回执后，被取消的旧请求又过了 10.016 秒才收到响应头。独立对话和修改后的任务各派发一次，分别排队 7,260 毫秒和 8,716 毫秒，模型返回到派发只用了 3 毫秒和 2 毫秒。真实服务商自然返回 429 时的等待建议仍待采样。

[任务与事件 API](api.zh-CN.md) · [可执行的轨迹验收](../tests/test_trace.py) · [指标与限额验收](../tests/test_runtime_metrics.py) · [行为评测](evaluation.zh-CN.md)
