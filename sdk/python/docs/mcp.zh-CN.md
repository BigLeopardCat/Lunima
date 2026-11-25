# 用 MCP 服务扩展 Lunima

[English](mcp.md) · 简体中文

Python 宿主可以作为 MCP 客户端，把另一个进程或 HTTP 服务提供的工具登记到 Lunima。官方 `mcp` Python SDK 负责协议协商与传输，`lunima.mcp` 负责把选中的工具绑定到具体资源、传回回执。外部服务继续使用自己的语言和工具实现。当前接口的方向是 Lunima 调用外部 MCP 工具。[MCP 工具协议](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) · [官方 Python 客户端](https://py.sdk.modelcontextprotocol.io/client/)

## 安装与第一次调用

在仓库根目录运行 `python -m pip install "./sdk/python[mcp]"`。已有平台 wheel 时，可以向 pip 提供带 `[mcp]` 后缀的 wheel 路径。这个 extra 安装官方 Python SDK 2.x，基础包可独立安装。

以下程序可从仓库根目录运行。测试服务只依赖官方 MCP SDK 和标准库，提供 `lookup(collection, text)`。应用把它登记为 `catalog.find`，将集合固定为本次授权的资源。

```python
import asyncio
import json
import sys
from pathlib import Path
from tempfile import TemporaryDirectory

from mcp import Client, StdioServerParameters

from lunima import Context, Decision, Grant, Runtime, Snapshot, ToolCall
from lunima.mcp import MCPToolBinding, bind_mcp_tools


def arguments(call: ToolCall) -> dict:
    return {"collection": call.resource, "text": json.loads(call.input)["text"]}


def decide(task: Snapshot) -> Decision:
    if task["observations"]:
        return Decision.complete(task["observations"][0]["output"])
    return Decision.act("catalog.find", "public", json.dumps({"text": task["goal"]}))


async def main() -> None:
    with TemporaryDirectory() as temp:
        work = Path(temp)
        server = Path("sdk/python/tests/fixtures/mcp_server.py").resolve()
        transport = StdioServerParameters(
            command=sys.executable, args=["-I", str(server), str(work / "calls.jsonl")]
        )
        async with Client(transport, read_timeout_seconds=15) as client:
            tools = await bind_mcp_tools(
                client.session, {"catalog.find": MCPToolBinding("lookup", "public", arguments)}
            )
            async with Runtime(sqlite=work / "tasks.db", model=decide, tools=tools.registry) as rt:
                ctx = Context("example", "user", "catalog", "assistant")
                task = await rt.submit(ctx, "MCP", grants=[Grant("catalog.find", "public")])
                result = await task.wait(timeout=10)
                print(json.loads(result["artifact"])["structuredContent"])


asyncio.run(main())
```

输出为 `{'collection': 'public', 'length': 3}`。接入 Streamable HTTP 时，把 `Client(transport, ...)` 的服务器参数换成自己的 MCP 端点 URL。宿主管理传输凭据和客户端生命周期。运行时应在客户端关闭之前退出。stdio 子进程和回环 Streamable HTTP 已通过同一组授权及调用验收。[真实传输测试](../tests/test_mcp.py)

## 工具与资源范围

- `bind_mcp_tools` 在同一个已连接的 `ClientSession` 上逐页读取 `tools/list`。即使已经找到要绑定的工具，也会读到最后一页，以便发现后续重名项。绑定的远端名称缺失或重复、游标重复，或第 256 页仍有下一页时，注册失败。服务更新工具列表后，宿主可以重新建立绑定。
- 默认参数映射会把远端描述和输入 Schema 登记到 Core。SDK 0.4.4 对缺失或纯空白的描述使用远端工具名，`MCPTools.definitions` 仍保留远端原始定义。
- `MCPTools.registry` 可直接传给 `Runtime`，或由现有 `ToolRegistry.include` 合并。`definitions[本地工具名]` 提供远端描述、输入与输出 JSON Schema，供宿主构造模型工具清单。展示给用户或模型的远端描述来自该服务。
- 每项绑定向 Core 登记一个远端工具和一个精确的 Lunima 资源名。Core 在派发前同时检查调用任务的 `Grant(本地工具名, 资源名)` 和工具绑定的资源。即使任务误获其他资源的授权，动作也会在产生 `dispatched` 事件及发出远端请求之前失败。
- 默认参数映射将 `ToolCall.input` 解析为 JSON 对象，并按原样传给服务。若参数里的路径、租户、集合或账户决定实际操作范围，宿主必须通过 `arguments(call)` 把这些选择固定到可信上下文或获准资源，并校验允许用户输入的字段。上例只从输入中读取 `text`，测试即使提供了 `collection="another"`，服务器实际收到的集合仍是 `public`。绑定 Lunima 的资源名本身不会改写远端 JSON 参数。
- 工具的 `readOnlyHint` 和 `idempotentHint` 由远端声明。跨目标版本重叠需要宿主在 `MCPToolBinding` 上显式指定 `overlap_revisions=True`。一个远端响应若要求新一轮输入，本适配器会进入原调用的错误处理，接下来的授权或询问由宿主决定。

安装带 `mcp` extra 的候选 wheel 后，从仓库根目录运行 `python -I -m unittest discover -s sdk/python/tests -p test_mcp.py -v`。终端打印逐项结果。第二页工具的验收使用独立 stdio 进程、临时 SQLite 和确定性模型，核对分页请求、授权后的实际调用与操作编号，并检查不符合远端输出 Schema 的响应进入待核实状态。

## 回执和恢复

每次派发只调用一次 `tools/call`。适配器在请求的 `_meta["io.github.bigleopardcat.lunima/operation-id"]` 中传递 Core 持久化的操作编号。MCP 服务如需支持核实，可以在产生外部效果时保存此编号以及实际结果，重连后用同一编号查询。编号本身只用于关联。

成功时工具回执是 UTF-8 JSON 字符串，包含按协议顺序排列的 `content`。远端提供 `structuredContent` 时也会保留。调用方可按内容块的 `type` 读取文本、资源引用或其他数据。默认回执上限 256 KiB，`max_result_bytes` 可设为 1 字节至 1 MiB。这个限制作用于写入 Lunima 的回执。绑定发现和每次远端请求的默认等待上限均为 30 秒，可用 `timeout` 调整。

工具报告 `isError`、JSON-RPC 错误、调用超时或返回过大的结果时，Core 会核实原操作。默认缺少独立回执来源时，任务进入等待，保留原编号和原因。宿主可以给绑定传入 `reconcile(call)`，按原编号和资源查实后返回 `Reconciliation.applied(output)`。确定能安全重试的操作才适用 `safe_to_retry()`。待核实的任务可通过 `await task.recheck(operation)` 继续。[工具回执与重试](extensions.zh-CN.md#带外部效果的工具)

升级后绑定若改到新资源，`reconcile` 仍接收原来的 `ToolCall`。宿主应根据原上下文和资源找到对应账本。如果旧账号或旧服务无法查询，应返回 `Reconciliation.unknown(...)`。核实回调与执行回调独立，已移出资源范围的写入无法重发。
