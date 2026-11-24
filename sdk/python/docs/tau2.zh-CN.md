# 使用 τ²-bench 评测航空客服对话

[English](tau2.md) · 简体中文

配对评测覆盖官方 τ²-bench v0.2.0 航空文本域的全部 50 道题。每道题分别由上游 `llm_agent` 和 Lunima 宿主运行两轮，共计划 200 次仿真。两组用同一套任务数据、领域政策、用户模拟器、代理和用户模型、试验种子、步数上限和上游评分器。`ALL` 评分器在本地检查合成环境、动作和沟通结果。[官方 v0.2.0 发布](https://github.com/sierra-research/tau2-bench/releases/tag/v0.2.0) · [固定版本评分器](https://github.com/sierra-research/tau2-bench/blob/f8de30c298689cbe0117d76a378e7315a17e5bd8/src/tau2/evaluator/evaluator.py)

Lunima 组为每次仿真提交一个原生 SDK 任务，使用独立的 SQLite 数据库。评测编排器决定代理何时回复、何时调用原有航空工具。Lunima 向同一个模型提供获授权的工具，校验参数并保存操作回执，再把观察结果交回编排器。代理推理接收公开的领域政策、可用工具和代理可见的对话。用户场景提供给用户模拟模型，评分条件由本地评分器持有。[宿主适配器](../evals/tau2_lunima/agent.py)

## 安装并运行脚本验证

在仓库根目录打开 PowerShell，准备 Python 3.12、`uv` 和本地构建的 Lunima SDK wheel。解压前校验上游源码压缩包的 SHA-256。依赖版本和标记来自上游锁文件，按 Python 3.12 选择平台 wheel。

```powershell
$tau = 'target/tau2-bench'
New-Item -ItemType Directory -Force $tau | Out-Null
curl.exe --fail --location --output "$tau/upstream.zip" https://codeload.github.com/sierra-research/tau2-bench/zip/f8de30c298689cbe0117d76a378e7315a17e5bd8
python -X utf8 -I sdk/python/evals/tau2_lunima/prepare.py "$tau/upstream.zip"
uv venv --python 3.12 "$tau/venv"
$tauPython = "$tau/venv/Scripts/python.exe"
uv pip install --python $tauPython --only-binary :all: --no-deps -r "$tau/locked-deps.txt"
uv pip install --python $tauPython --no-deps -e "$tau/upstream" '<Lunima-wheel-路径>'
uv pip check --python $tauPython
& $tauPython -X utf8 -I sdk/python/evals/tau2_lunima/run.py --smoke
```

脚本在两组各运行一道官方用例，全程离线。预写对话会触发一次合成订票查询并结束仿真。结果写入 `target/tau2-bench/smoke/summary.json`、两份对话轨迹和一份 Lunima SQLite 数据库。它用于复验模型和工具接线，奖励对应预写对话。

## 运行完整航空域

连接一个已获模型调用授权、兼容 OpenAI 的本机代理。在评测进程环境中传入它的临时 `OPENAI_API_KEY`，并把 `OPENAI_API_BASE` 设置为以 `/v1` 结尾的回环地址。两组的 DeepSeek V4.1 Flash 均使用非思考模式。上游文本对话保存发言内容和工具调用，而 DeepSeek 思考模式下带工具的对话还要求传回推理历史。[DeepSeek 工具调用历史约定](https://api-docs.deepseek.com/guides/thinking_mode/)

```powershell
& $tauPython -X utf8 -I sdk/python/evals/tau2_lunima/run.py --out "$tau/hosted" --model openai/deepseek-v4.1-flash --concurrency 4
```

在 Windows 上，默认跳过的桌面验收测试可以为评测进程配置临时本机代理凭据。代理从桌面凭据库读取所选 OpenCode Go 配置，检查配额并记录服务商用量和耗时。先在桌面端配置模型，从 Visual Studio 开发者终端进入仓库根目录执行以下命令。[OpenCode Go 配额说明](https://opencode.ai/docs/console/go/#usage-limits)

```powershell
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = 'deepseek-v4.1-flash'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path $tau) 'hosted'
cargo test --locked -p lunima-desktop configured_desktop_tau2_airline -- --ignored
```

评测在发出首个请求前登记每次仿真，最多同时执行四次。两组、50 道题、每题两轮，共有 200 个登记位置。出现认证、授权、配额、限流或代理不可用时，代理先保存停止原因，再拒绝排队中的模型请求。已发出的请求仍记录状态和费用，暂停后才收到的模型结果会结束该仿真。模型调用重试已关闭。已登记的仿真保留结果、失败或中断状态，恢复时只登记其余位置。已经执行的工具留在各自的仿真环境与回执中。

只有明确的限流错误码与 `Retry-After` 同时出现，且等待时间大于零并且不超过 60 秒，评测才会在所有活动仿真收尾后等到该时刻，再恢复登记一次。迟到的配额、认证或未知限流可以阻止这次恢复。配额耗尽、无法分类的 429 和第二次短期限流会持久暂停。同一账本的恢复次数跨进程保留。需要在首个 429 停止时，传入 `--fail-fast`，或为桌面代理设置 `LUNIMA_TAU2_FAIL_FAST=1`。

供应商错误码、观测时间、`Retry-After` 和已知耗尽的计量窗口写入停止证据。报告的 `cooldown_not_before` 是符合上述恢复条件的最早时刻，单位为 UTC Unix 秒。缺少计时证据时该字段为空。OpenCode 用量回执中经验证的各窗口重置时刻写入 `usage_resets_at`。只有所有耗尽窗口都有已知重置时刻时，才提供 `quota_reset_not_before`，并且仍保留人工确认的暂停状态。代理修复后，可用原输出路径加 `--resume-broker` 继续因代理不可用而停止的评测。进程退出后，可执行 `--report-only` 从账本重新生成报告。[OpenCode Go 用量接口](https://opencode.ai/docs/console/go/)

旧日志中的 429 发生于北京时间 2026-11-25 00:34:51。当时计划 200 次，登记 104 次，已评分 83 次，形成 41 对同轮结果。该请求前最近一次滚动、每周和每月用量读数分别为 1%、0%、0%。旧日志只保留 429 状态，无法区分瞬时限流与配额限制，也无法确定下次可测试时间。这样的停止记录会阻止自动继续。

获得明确的复测授权后，可在同一个输出目录放行一次未知 429 探测。代理先读取旧停因，再只读查询 OpenCode 三个用量窗口。三个窗口均正常后，以单并发运行首个尚未登记的仿真。新的 429 会立即结束这次探测。探测和结果记录在 `summary.json` 的 `quota_canary` 字段，原停止记录仍阻止其他位置。已登记仿真和探测位置不会重跑。

```powershell
$env:LUNIMA_TAU2_PROBE_429 = '1'
try {
    cargo test --locked -p lunima-desktop configured_desktop_tau2_airline -- --ignored
} finally {
    Remove-Item Env:LUNIMA_TAU2_PROBE_429
}
```

探测完成并获得评分后，经明确授权可使用 `LUNIMA_TAU2_RESUME_AFTER_CANARY=1` 调用同一个桌面入口。代理重新核对官方用量，评测账本在事务中只接受与当前停止记录完全相同的成功探测。期间出现的新停因会阻止原探测授权续跑。这个入口继续同一个 200 次计划中尚未登记的仿真。

在已安装的固定版本环境中离线复验恢复、并发和计费。回环代理使用进程内 HTTP 替身和临时 SQLite，输出逐项测试结果。

```powershell
$env:TAU2_DATA_DIR = (Resolve-Path "$tau/upstream/data").Path
$env:LITELLM_LOCAL_MODEL_COST_MAP = 'True'
& $tauPython -X utf8 -I -m unittest discover -s sdk/python/evals/tau2_lunima -t sdk/python/evals -v
```

## 查看产物

| 产物 | 内容 |
| --- | --- |
| `summary.json` | 计划、已启动和已评分数量，配对结果，终止和奖励失败原因，逐条耗时与工具次数，以及服务商耗时和可用的费用字段。 |
| `upstream-results.json`、`lunima-results.json` | 已评分用例的官方格式对话轨迹和奖励。 |
| `ledger.sqlite` | 已提交的登记信息和逐条结果，含错误与捕获到的部分轨迹。 |
| `runtime/*.sqlite` | 隔离的 Lunima 任务、对话记录和工具回执。 |
| `provider.jsonl` | 桌面代理的配额读数、停止证据、请求耗时、状态和费用。 |

一组内的所有题目和轮次都有分数后，才会输出该组的全域官方 pass¹ 和 pass²。pass² 计算两轮均成功的题目比例。若有缺失分数，报告仍提供已评分的配对结果，以及已经确认成功的仿真占全部计划的比例。另有一项配对子集指标，仅纳入两组的两轮都已评分的题目，并记录题号、分母和该子集的 pass¹、pass²。配额消耗和实际扣款分别记录，缺少费用数据时不填合计。[上游指标实现](https://github.com/sierra-research/tau2-bench/blob/f8de30c298689cbe0117d76a378e7315a17e5bd8/src/tau2/metrics/agent_metrics.py) · [OpenCode 费用字段](https://opencode.ai/docs/console/api/inference#cost)

### 11 月 25 日航空对照结果

原计划固定 SDK 0.3.2 和 DeepSeek V4.1 Flash。200 场各登记一次，177 场取得评分。其余 23 场中，12 场运行失败，6 场进程中断，5 场因服务商返回停止信号而结束。遇到 429 后，单场恢复探测取得了评分。未评分场次保留原记录，运行器以表示数据不完整的退出码结束。

同题同轮且双方均有评分的 87 对中，双方都通过 50 对、都失败 30 对，仅 Lunima 通过 3 对、仅上游通过 4 对。两组两轮均有评分的 38 题上，单次平均成功率均为 61.8%，两轮都成功的分别为 20/38 和 22/38。完整航空域的两轮成功率缺少数据。本地报告目录为 `target/tau2-bench/hosted/`。

### 离线复验工具发现

在上面的虚拟环境中，使用缓存的官方航空工具定义和两份已评分轨迹。每场奖励为 1 的仿真取模拟用户第一条非空原话作为查询，运行当前 SDK 的词法检索并展开排名第一条。按助手调用和工具回执的同一编号找出首个实际执行工具。脚本在本地生成报告，保留输入指纹，不调用模型和航空工具。

```powershell
$previousPythonPath = $env:PYTHONPATH
try {
    $env:PYTHONPATH = (Resolve-Path 'sdk/python/src').Path
    & $tauPython -X utf8 -B sdk/python/evals/tau2_lunima/catalog_replay.py --upstream-root "$tau/upstream" --upstream-archive "$tau/upstream.zip" --results-dir "$tau/hosted" --output target/tool-discovery-comparison/comparison.json
} finally {
    $env:PYTHONPATH = $previousPythonPath
}
```

14 个工具的完整 OpenAI schema 为 10,365 UTF-8 紧凑 JSON 字节。常驻全部工具名称为 322 字节。最多五条摘要加展开排名第一条，在 109 场的平均尺寸为 1,463.19 字节，中位数 1,221 字节，平均比完整 schema 少 85.88%。历史首工具进入前五的有 34/109 场，其中上游 18/56、Lunima 16/53。该比例只衡量与历史工具行为的一致性。报告按两组给出分母、候选和字节分布，字节统计以工具定义与发现结果为范围。[离线脚本](../evals/tau2_lunima/catalog_replay.py)
