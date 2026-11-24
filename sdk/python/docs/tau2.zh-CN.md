# 使用 τ²-bench 评测航空客服对话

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

评测在发出首个请求前登记每次仿真，最多同时执行四次。模型请求重试已关闭，失败和中断都保存在账本中。用同一输出路径重启时，只继续尚未登记的仿真。出现认证、授权、配额、限流或代理不可用时，停止状态会保存并阻止登记新仿真。代理修复后，可用原输出路径加 `--resume-broker` 继续仅因 HTTP 503 停止的评测，原来的仿真记录和停止原因都会保留。进程退出后，可执行 `--report-only` 从账本重新生成报告。

## 查看产物

| 产物 | 内容 |
| --- | --- |
| `summary.json` | 计划、已启动和已评分数量，配对结果，终止和奖励失败原因，逐条耗时与工具次数，以及服务商耗时和可用的费用字段。 |
| `upstream-results.json`、`lunima-results.json` | 已评分用例的官方格式对话轨迹和奖励。 |
| `ledger.sqlite` | 已提交的登记信息和逐条结果，含错误与捕获到的部分轨迹。 |
| `runtime/*.sqlite` | 隔离的 Lunima 任务、对话记录和工具回执。 |
| `provider.jsonl` | 桌面代理的配额读数、请求耗时、状态，以及服务商返回的费用数据。 |

一组内的所有题目和轮次都有分数后，才会输出该组的全域官方 pass¹ 和 pass²。pass² 计算两轮均成功的题目比例。若有缺失分数，报告仍提供已评分的配对结果，以及已经确认成功的仿真占全部计划的比例。另有一项配对子集指标，仅纳入两组的两轮都已评分的题目，并记录题号、分母和该子集的 pass¹、pass²。配额消耗和实际扣款分别记录，缺少费用数据时不填合计。[上游指标实现](https://github.com/sierra-research/tau2-bench/blob/f8de30c298689cbe0117d76a378e7315a17e5bd8/src/tau2/metrics/agent_metrics.py) · [OpenCode 费用字段](https://opencode.ai/docs/console/api/inference#cost)
