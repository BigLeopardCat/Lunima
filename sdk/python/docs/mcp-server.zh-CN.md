# 让 MCP 客户端调用 Lunima

[English](mcp-server.md) · 简体中文

已有 Python 宿主可以把自己的 `Runtime` 导出为一个 MCP stdio 服务。第三方客户端能提交任务、查看状态与事件、修订目标和取消任务。应用选定模型、工具、身份、授权和人工审批策略。安装 `lunima[mcp]` 后才需要导入 `lunima.mcp_server`。反过来让 Lunima 使用其他 MCP 服务提供的工具见[接入外部 MCP 工具](mcp.zh-CN.md)。

## 启动一个宿主

在仓库根目录运行 `python -m pip install "./sdk/python[mcp]"`，将下面的示例保存为 `host.py`。它使用 SQLite 和本地回显工具，读写数据的路径由启动宿主的人指定。

```python
import asyncio
import sys
from pathlib import Path

from lunima import Context, Decision, Grant, Runtime, Tool
from lunima.mcp_server import create_mcp_server, serve_mcp_stdio


def model(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act("notes.echo", "draft", task["goal"])


async def main():
    context = Context("local", "operator", "mcp-chat", "assistant")
    async with Runtime(
        sqlite=Path(sys.argv[1]),
        model=model,
        tools={"notes.echo": Tool(lambda call: call.input)},
    ) as runtime:
        server = create_mcp_server(
            runtime,
            context,
            grants=[Grant("notes.echo", "draft")],
            expose_results=True,
        )
        await serve_mcp_stdio(server)


if __name__ == "__main__":
    asyncio.run(main())
```

在客户端的 stdio 服务配置里，将 `command` 指向安装了 Lunima 和 MCP 的 Python 解释器，将 `args` 设为 `["/absolute/path/host.py", "/absolute/path/tasks.sqlite"]`。客户端负责启动进程和连接标准输入输出。已有异步宿主可以直接在打开的 `Runtime` 上调用工厂，再等待 `serve_mcp_stdio(server)`。每个数据库运行一个调度宿主，PostgreSQL 宿主可使用 `Runtime(postgres=...)`。

## 调用顺序

1. 通过 `tools/list` 发现接口。调用 `lunima_submit`，传入 `{"goal":"写一条草稿","command_id":"draft-001"}`。它立即返回任务 ID 和 `handle`，实际工作在调度器中运行。保存本次命令 ID 和句柄。
2. 调用 `lunima_status` 并传入 `{"handle":"<handle>"}`。结果带有 `state`、`version`、`cursor` 和 `waiting_on`。等待原因只含种类，例如 `action_approval` 或 `user_input`。在宿主处理相应请求后再次读取状态。
3. 调用 `lunima_trace` 并提供句柄，首次读取使用 `after=0`，后续传回 `next_after`，每页最多 200 条。事件含持久序号、类型、发生时间、任务版本和关联操作 ID。状态与 trace 均不返回系统指令、目标、记忆、工具参数、回执正文或人工审批内容。
4. 调用 `lunima_steer`，提供 `handle`、当前 `version`、新 `command_id`、`text` 和 `mode`。默认 `append` 追加要求，`replace` 替换目标。`lunima_cancel` 接收句柄、当前版本和新命令 ID。回执给出本次提交时的任务状态与版本。
5. 宿主开启 `expose_results=True` 时增加 `lunima_result`。它仅交付已完成任务的最终 `artifact`。交付物可能含工具读取或模型生成的业务数据，宿主应按调用方身份决定是否开放。其他状态返回 `result_unavailable`。

写入重试需沿用相同命令 ID 和原始参数。同一命令 ID 对应不同内容，或以过期版本送入新命令，都会得到 `conflict`。先读取最新状态再决定如何变更。工具错误通过 MCP 的 `isError` 和 `structuredContent.code` 返回。未知参数或错误类型返回 `invalid_arguments`，无效句柄和不可见任务统一返回 `task_unavailable`，其他运行时错误返回 `runtime_request_failed`。

## 身份、工具权限和重启

一个服务实例绑定一个可信 `Context`，拥有该 stdio 连接的客户端按这个身份执行。启动器和操作系统负责限制谁可以启动及连接此进程，远程网站仍需在自己的后端认证用户。客户端无法在工具参数中指定租户、人员、对话、Agent、工具授权或审批决定。需要人工批准时，由宿主通过已认证的人员界面核对真实动作并调用 `Task.review_action`。[系统指令与人工审批](policies.zh-CN.md)

`grants` 默认空。宿主列出的每个工具和资源组合会授予该入口提交的每一项任务，Core 在派发时再次校验。若配置了能修改或删除外部数据的能力，连接该入口的客户端便可在授权范围内提出这些动作。宿主可为这些工具设置逐次审批。模型按 `Context` 使用已有记忆，可能将其用于最终交付物。需要隔离两组用户的数据时，应为它们配置不同的主体。每项任务还受宿主配置的完成策略约束。

服务器只接受本入口签发的任务句柄。其他宿主任务的 UUID 无法用来查询或变更它们。句柄绑定完整身份、固定工具授权和结果可见性。默认密钥仅存在于当前服务进程，重启后可用原命令 ID 和原目标再次提交，取得同一持久任务的新句柄。要让原句柄跨重启有效，给 `create_mcp_server` 传入来自宿主密钥存储的 `signing_key`（至少 32 个随机字节），并沿用相同身份、授权和结果可见性。修改入口配置会产生不同的命令作用域。持有同一入口连接和某项任务句柄的客户端都能操作该任务，宿主应隔离不同用户的连接和句柄。

## 复验

安装带 `mcp` 的本机 wheel 后，从仓库根目录运行 `python -I -m unittest discover -s sdk/python/tests -p test_mcp_server.py -v`。测试用官方客户端启动独立 Python 宿主进程，覆盖重试、版本冲突、人工等待、跨身份和原始 ID 拒绝、密钥变更、状态脱敏与交付物读取。设置 `LUNIMA_TEST_DATABASE_URL` 时使用 PostgreSQL。[MCP 工具协议](https://modelcontextprotocol.io/specification/2026-07-28/server/tools) · [官方 Python SDK](https://github.com/modelcontextprotocol/python-sdk)
