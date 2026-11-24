# 公开函数调用评测

[English](bfcl.md) · 简体中文

这项可选检查使用 Berkeley Function-Calling Leaderboard（BFCL）的六条原始公开样本。样本 ID 固定。`multiple_1`、`multiple_2`、`multiple_5` 和 `multiple_8` 要求选择工具并提供实参。`irrelevance_12` 和 `irrelevance_15` 检查现有工具不适用时能否避免调用。脚本从发布的 wheel 读取原始提示、工具定义和答案标签，并校验其 SHA-256。[BFCL 2026.3.23 发布与来源](https://pypi.org/project/bfcl-eval/2026.3.23/) · [Berkeley 源代码版本](https://github.com/ShishirPatil/gorilla/tree/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/data) · [Berkeley 数据集许可，Apache 2.0](https://huggingface.co/datasets/gorilla-llm/Berkeley-Function-Calling-Leaderboard)

两种模式都使用 Inspect Evals 0.30.0 的单轮 BFCL 评分器。Inspect Evals 维护 Berkeley 评分器的移植版本。它对模型提出的函数名和实参评分，也检查应当不调用时是否确实没有提出调用。[Inspect Evals BFCL 源代码与方法](https://github.com/UKGovernmentBEIS/inspect_evals/tree/cb6b9341bfbd057446722ecf307e433320530d12/src/inspect_evals/bfcl) · [Inspect Evals 0.30.0，MIT](https://pypi.org/project/inspect-evals/0.30.0/) · [Inspect AI 0.3.292，MIT](https://pypi.org/project/inspect-ai/0.3.292/)

## 运行检查

使用 Python 3.12，并在独立环境中安装 Lunima 候选 wheel。从仓库根目录安装可选评测器，再下载作为数据源的基准 wheel。

```console
python -m pip install "inspect-ai==0.3.292" "inspect-evals[bfcl]==0.30.0"
python -m pip download --only-binary=:all: --no-deps "bfcl-eval==2026.3.23" --dest target/bfcl-wheel
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl --provider-only
```

默认每题通过 Python SDK 向 Rust 运行时提交一个任务，使用临时 SQLite 数据库。模型的工具列表由 SDK 回调中权限范围内的工具定义生成。内核校验参数、派发到模拟工具并持久化观察。模拟工具记录操作并返回固定回执。`--provider-only` 模式使用 Inspect 的标准 BFCL 求解器请求并记录一次调用提议，无需执行工具。

上述命令使用预先写好的模型输出。Windows 上以 Python 3.12 和 SDK 0.3.2 运行，两种模式均得到 5/6。运行时派发并记录了预期的四次调用，两条不调用样本均无派发。Inspect Evals 0.30.0 拒绝了 `multiple_8` 中嵌套参数 `budget` 的标量值，Berkeley 发布的字典检查器接受相同的值。烟测保留原题和这项评分差异。[Berkeley AST 检查器](https://github.com/ShishirPatil/gorilla/blob/6ea57973c7a6097fd7c5915698c54c17c5b1b6c8/berkeley-function-call-leaderboard/bfcl_eval/eval_checker/ast_eval/ast_checker.py)

`target/bfcl-inspect/` 下的 Inspect `.eval` 日志包含逐题评分。运行时日志另含原生任务 ID、实际派发的操作 ID 和 `dispatch_matches_proposal`。比较结果时同时查看提议评分和实际派发。六题结果仅覆盖本次选定的单轮调用。

如需运行托管模型，追加 `--model provider/model-id`，使用支持原生函数调用且已为 Inspect 配置凭据的模型。再加 `--provider-only` 用同模型跑基线。每种模式每题最多请求一次模型响应，模型重试已关闭。发给模型的内容仅包含公开提示和工具元数据。工具处理器不具备文件、Shell、网络或账号能力。[Inspect 模型配置](https://inspect.aisi.org.uk/models.html)

获授权的宿主也可提供自己捕获的工具调用。追加 `--export-requests target/bfcl-requests.json` 可导出公开样本 ID、消息和函数定义，导出中不含答案标签。通过 `--responses target/bfcl-responses.json` 传回模型消息。响应文件为 JSON 数组，每条样本对应一条记录，包含原始 `id` 和供应商响应中与 OpenAI 兼容的 `message` 对象。运行器在两种回放日志中都记录响应文件的哈希。

Windows 的忽略测试只接受与冻结样本完全一致的请求文件，并使用已获授权执行这六条公开请求的模型配置。请从 Visual Studio 开发者终端运行。请求文件包含公开输入，响应文件保留供应商回复和 HTTP 状态。桌面凭据库在原生测试进程内提供凭据。[桌面响应捕获辅助程序](../../../apps/desktop/src-tauri/src/integrations/models/bfcl_eval.rs)

```powershell
$bfclWheel = 'target/bfcl-wheel/bfcl_eval-2026.3.23-py3-none-any.whl'
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --export-requests target/bfcl-requests.json
$env:LUNIMA_EVAL_BFCL_REQUESTS = (Resolve-Path 'target/bfcl-requests.json').Path
$env:LUNIMA_EVAL_MODEL_WORKSPACE = Join-Path $env:LOCALAPPDATA 'dev.lunima.desktop/workspace'
$env:LUNIMA_EVAL_MODEL = '<authorized-model-id>'
$env:LUNIMA_EVAL_REPORT = Join-Path (Resolve-Path target).Path 'bfcl-responses.json'
cargo test --locked -p lunima-desktop configured_desktop_model_bfcl -- --ignored
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --responses target/bfcl-responses.json
python -X utf8 -I sdk/python/evals/bfcl.py --data-wheel $bfclWheel --responses target/bfcl-responses.json --provider-only
```

2026 年 11 月 24 日，Windows 桌面辅助程序使用 OpenCode Go 的 `deepseek-v4.1-flash` 执行了一批请求。六条请求均返回 HTTP 200，共用时 72.35 秒。模型在四道工具调用题中均选中了预期工具，两道无适用工具的题均未提出调用。两种回放均为 5/6，差异仍来自上述 `multiple_8` 的预算参数比较。Lunima 回放派发并持久化四次调用，操作 ID 各不相同。两道不调用题均无派发。响应捕获文件和回放日志保留逐题结果。
