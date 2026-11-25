# 扩展模型、工具与完成判据

[English](extensions.md) · 简体中文

模型是从 `Snapshot` 返回 `Decision` 的函数。一个宿主可在函数里按 `task["context"]["agent"]` 选择不同策略。工具接收 `ToolCall` 并返回字符串回执。完成判据检查候选产物。三者都支持普通函数和异步函数。

## 定义任务何时完成

默认判据接受与当前目标版本的一项工具输出完全相同的内容。需要汇总多项结果时，可以把以下函数作为 `Runtime(completion=validate_summary, ...)` 的参数。这个例子约定输入含两段文本，最终答复按观察顺序逐行列出它们。

```python
from lunima import Snapshot


def validate_summary(task: Snapshot, candidate: str) -> None:
    lines = [item["output"] for item in task["observations"]]
    if len(lines) != 2 or candidate != "\n".join(lines):
        raise ValueError("expected both observed lines in order")
```

正常返回 `None` 表示接受，抛出异常会将原因记录在对应任务版本的 `problem` 中。判据在事务外运行，重启后可能重算，应避免发送、写文件等副作用。用户在校验期间可以改要求或取消。有必须批准的外部交付时，判据先核验待交付内容；批准后以目标工具的真实回执结束任务。需要私下检查时，通过 `Decision.conclude` 提交发现或静默结束。

## 组合本地提供者

```python
from lunima import Tool, ToolCall, ToolRegistry


async def count_lines(call: ToolCall) -> str:
    return str(len(call.input.splitlines()))


def tools() -> dict[str, Tool]:
    return {"text.count_lines": Tool(count_lines, overlap_revisions=True, resources=("document",))}


registry = ToolRegistry()
registry.include(tools())
```

在 `Runtime(..., tools=registry)` 创建时冻结这次运行所用的名单。模型用 `Decision.act("text.count_lines", "document", text)` 提议调用。宿主提交任务时还须授予 `Grant("text.count_lines", "document")`。注册表按完整名字匹配，批量合并遇到冲突会保留原表。提供者可用命名空间减少不同包的名字冲突。

`Tool(..., resources=("document", "archive"))` 将工具的可用资源固定为这两个名字。构造工具时会复制名单。资源标识是非空字符串，区分大小写，首尾空白和控制字符无效。每个名字完整匹配，例如 `"files/*"` 只匹配这串文字。省略 `resources` 沿用由任务授权约束资源的行为。传入空集合会停用所有新派发，同时可以保留原操作的回执查询。动作需要同时满足工具资源范围和任务授权。范围不匹配时，Core 在记录派发、触发工具审批和调用 Python 之前结束该动作。

## 结构化参数与回执

给 Python 的 `Tool` 提供 `ToolDefinition(description, input_schema, effect, receipt)`。参数使用 JSON Schema，回执说明写清成功调用能证明什么。例如，收件箱读取可以说明结果是否包含已确认发出的回复。Rust 在开启 `structured-tools` 特性后使用 `ToolRegistry::register_structured`。模型在 `task["tools"]` 中看到本任务获准使用的工具、资源及其描述。

用 `Decision.call(name, resource, arguments)` 提交 JSON 参数。提议有误时，`tool_feedback` 给出有数量上限的 JSON Pointer 路径及要求，例如 `/body/content` 和 `required field`。遇到不允许的对象字段时，指针直接定位该字段，字段名中的斜线和波浪号按 JSON Pointer 转义。每次最多返回八项，模型可以在审批、派发前修正提议。连续第三次无效提议会让当前目标版本失败。修正后的写入仍需满足宿主配置的审批要求。已经派发的写入在超时或重启后沿用原操作编号核实回执。

MCP 客户端默认直接传递 JSON，并使用远端公布的参数模式。自定义参数映射可通过 `MCPToolBinding.definition` 描述本地输入。每个绑定的授权、审批与回执核实由宿主配置。插件作者可以给 `lunima.testing.check_tool_contract` 提供一个无效输入、一个有效输入和回执判定函数。它执行一次获批的测试操作，返回供插件作者与独立账本核对的操作编号。[提供方测试](../tests/test_tool_contract.py) · [MCP 测试](../tests/test_mcp.py)

## 独立发行工具包

假设上面的 `tools` 工厂位于自己的 Python 包 `my_text_tools`。在该包的 `pyproject.toml` 中声明标准 entry point。

```toml
[project.entry-points."lunima.tools"]
text = "my_text_tools:tools"
```

安装工具包后，由宿主选择并加载它。工厂是无参数函数，返回工具名到 `Tool` 的映射。多个发行包声明同一个 entry point 名称时，加载会报错。

```python
from lunima import ToolRegistry

registry = ToolRegistry()
registry.load("text")
```

插件代码在宿主 Python 进程中执行，具有宿主进程的权限。宿主应只加载自己信任的发行包。内核对任务执行范围单独进行资源授权。[Python entry point 规范](https://packaging.python.org/en/latest/specifications/entry-points/)

## 带外部效果的工具

服务端收到写请求时，可能已经执行成功而调用方只收到超时。使用 `call.operation` 作为幂等键，将这个编号传给外部服务。为 `Tool(execute, reconcile=lookup)` 提供查询回调，按原编号和资源检查回执。

| 回执查询结果 | 运行时行为 |
| --- | --- |
| `Reconciliation.applied(output)` | 记录已验证结果，可继续当前版本的计划 |
| `Reconciliation.safe_to_retry()` | 在目标、状态和授权仍有效时，允许以相同编号再次执行。首次调用超时后先等待核实 |
| `Reconciliation.unknown(reason)` | 保留待核实的操作和原因，宿主稍后可 `await task.recheck(operation)` |

对外部状态有影响的工具使用默认 `overlap_revisions=False`。只读调用可以显式允许跨目标版本重叠。提供者升级时应继续识别已有操作编号。临时缺少提供者时，已派发的操作会保留待核实状态。模型重新得出一个相似结论不能代替外部系统的回执。

缩减工具的 `resources` 后，`reconcile(call)` 仍会收到原操作的 `resource`、`context` 和 `operation`。回调可凭这些信息查询原服务的账本。返回 `safe_to_retry()` 后，调度器会重新检查当前可用资源，已停用的资源无法再次执行。[SDK 回归](../tests/test_extensions.py)
