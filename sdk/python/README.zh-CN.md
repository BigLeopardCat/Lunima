# Lunima

[English](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/README.md) · 简体中文

Lunima 是可嵌入的异步 Agent 运行时。开发者提供模型和工具，内核负责任务调度、授权、目标修订、事件和恢复。Python 应用使用 `asyncio` 调用随包分发的 Rust Core，可以选择 SQLite 或 PostgreSQL。

## 安装

支持 Python 3.11 及以上版本。拿到与平台匹配的 wheel 后，在项目虚拟环境中用 `python -m pip install <wheel 文件路径>` 安装。wheel 内含执行程序。也可以从独立的 `lunima-0.4.4.tar.gz` 安装，pip 会通过 Maturin 在本机编译，源码包内含对应版本的 Core。

部署时在最终发布路径创建虚拟环境，并在该目录安装 wheel。安装器生成的启动脚本可能保存该环境中 Python 解释器的绝对路径。切换发布目录时，先在新目录创建环境、重新安装，再切换服务。任务数据库和宿主回执流水继续使用原持久化位置。

升级到 0.4.0 时，请一并更新 wheel 中的 Python 包和原生执行程序。两者启动时会核对私有协议版本，避免旧进程忽略新请求的会话范围。既有数据库中的已确认偏好仍可通过原接口和命令编号读取或重放。

在仓库根目录构建发行物的命令如下。需要 Rust 1.92+ 和 C 编译工具。Linux 源码构建还需要 OpenSSL 开发文件和 pkg-config。产物写入 `target/python-dist`。

```console
python -m pip install build
python -m build --outdir target/python-dist sdk/python
python -m pip install --no-index --find-links target/python-dist lunima==0.4.4
```

安装带 `mcp` extra 的 wheel 后，在仓库根目录运行 `python -I -m unittest discover -s sdk/python/tests -p test_mcp.py -v`。终端显示独立 stdio 服务和回环 HTTP 服务的逐项结果，覆盖分页发现、授权与回执核实。[MCP 客户端接入示例](docs/mcp.zh-CN.md)

## 第一个运行时

已有 Web 后端可以先运行两个领域共用的 Starlette 宿主。示例覆盖服务端身份绑定、工具授权、写入审批、任务事件流和断线重连。[Web 宿主启动与调用](examples/web_host/README.zh-CN.md)

下面的程序可以独立运行。它注册一个文本工具，授予本次任务读取指定资源的能力，再从工具回执交付结果。

```python
import asyncio
from pathlib import Path
from tempfile import TemporaryDirectory

from lunima import Context, Decision, Grant, Runtime, Snapshot, Tool, ToolCall


def decide(task: Snapshot) -> Decision:
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act("text.normalize", "input", task["goal"])


async def normalize(call: ToolCall) -> str:
    return " ".join(call.input.split())


async def main() -> None:
    with TemporaryDirectory() as directory:
        async with Runtime(
            sqlite=Path(directory) / "state.db",
            model=decide,
            tools={"text.normalize": Tool(normalize, overlap_revisions=True)},
        ) as runtime:
            ctx = Context("example", "user-1", "chat-1", "assistant")
            task = await runtime.submit(ctx, "a   b", grants=[Grant("text.normalize", "input")])
            print((await task.wait(timeout=10))["artifact"])


asyncio.run(main())
```

输出为 `a b`。可用普通函数或异步函数实现模型和工具。同步回调在线程中运行，异步回调使用宿主的事件循环。工具获得稳定的 `operation` 编号，可以用它记录和查询外部效果。

安装 SDK 0.4.1 后，用 `await runtime.conversations(ctx)` 列出该身份可见的会话。以下命令在临时 SQLite 数据库中验证目录隔离、分页和标题，结果打印在终端。

```console
python -I -m unittest discover -s sdk/python/tests -p test_runtime.py -k conversation_directory -v
```

SDK 0.4.2 支持向主人指定的会话投递原文。安装 wheel 后，从仓库根目录运行以下命令，终端会报告目标正忙、操作重放、收件来源及时间的验证结果。

```console
python -I -m unittest discover -s sdk/python/tests -p test_runtime.py -k conversation_message -v
```

## 带来源的上下文与文档检索

通过 `Runtime(context_policy=ContextPolicy(...), ...)` 可以将已授权记忆、带来源的文档片段和早先对话纳入模型的证据预算。在仓库根目录执行 `python -m unittest discover -s sdk/python/tests -p test_retrieval.py -v` 检查纠错、遗忘与隔离。公开检索复验会将每个问题的全文与 pgvector 名次写到 `target/retrieval-acceptance.json`。[配置、测试数据库及复验命令](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/retrieval.zh-CN.md)

证据与记忆复验记录片段排序、模型实际收到的上下文、引用依据，以及重启后有授权的记忆召回。[复现方法和实测结果](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/evidence.zh-CN.md)

## 接入自己的项目

| 需求 | 公共接口 |
| --- | --- |
| 组合独立模块或安装第三方工具包 | `ToolRegistry.include`、`ToolRegistry.load`、`Tool`、`Reconciliation` |
| 核验模型提出的最终答复或待交付内容 | `Runtime(completion=...)`、`CompletionPolicy` |
| 配置系统指令和按工具或资源进行的人工审批 | `Runtime(system_instructions=...)`、`Runtime.set_approval_policy`、`Task.review_action` |
| 接入已有 MCP 服务或向外部客户端开放任务 | 可选 `lunima[mcp]` 包提供的 `lunima.mcp` 与 `lunima.mcp_server` |
| 导出不含业务内容的运行记录 | `Task.trace(after=..., limit=...)` |
| 定位首个工具派发延迟、设置任务限额 | `Runtime.metrics`、`Task.timing`、`ExecutionLimits`、`Task.set_limits` |
| 提交、改要求、取消或等待 | `Runtime.submit`、`Task.steer`、`Task.cancel`、`Task.wait` |
| 用户回复、交付批准、释放暂停点 | `Task.reply`、`Task.decide`、`Task.release` |
| 列出会话、恢复对话和订阅任务事件 | `Runtime.conversations`、`Runtime.history`、`Runtime.task`、`Task.snapshot`、`Task.events`、`Task.stream` |
| 调整计划、委派、按主题记忆、安排跟进 | `Decision.plan`、`Decision.delegate`、`Runtime.change_memory`、`Runtime.schedule` |

要让一个会话请另一个会话查实时状态，宿主先从已认证用户的会话目录确定收件方，再把允许的路由随任务提交。例如，`await rt.submit(ctx, "请运营会话查一下网关的当前状态", peers=[Peer("ops-room", "operator", [Grant("status.read", "gateway")], label="运营")])` 让 Chat Completions 模型可以向指定会话委派。宿主在运行时注册状态工具，工具回调收到运营会话的身份。发起方从 `delegates` 读取子任务编号和答复，默认完成规则允许直接交付该答复。

安装候选 wheel 后，在仓库根目录运行 `python -I -m unittest discover -s sdk/python/tests -p test_chat_completions.py -k existing_peer -v`。终端会显示本地 HTTP 模型服务和单个工作槽能否从已有收件会话读取新状态，并向原任务交回结果。

宿主用 `scope="conversation"` 保存只在本次对话使用的事实，用 `scope="subject"` 保存用户明确希望跨对话使用的偏好。读取时为任务授予相应的话题。安装 wheel 后，从仓库根目录运行下列命令，终端会显示两种范围的授权、来源、纠正和遗忘测试结果。[带来源的上下文与文档检索](docs/retrieval.zh-CN.md)

```console
python -I -m unittest discover -s sdk/python/tests -p test_retrieval.py -k memory -v
```

每个数据库对应一个运行时所有者，宿主在应用生命周期内打开它，供多个请求共用。用 `postgres=dsn` 选择 PostgreSQL，用 `sqlite=path` 选择文件数据库。身份认证、接入渠道、工具凭据和业务策略属于宿主。[公共 API 与生命周期](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/api.zh-CN.md) · [编写和分发扩展](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/extensions.zh-CN.md)

运行中核验权限、协议和模型行为的示例见各自的开发指南。[系统指令与审批](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/policies.zh-CN.md) · [外部 MCP 工具](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/mcp.zh-CN.md) · [向 MCP 客户端提供任务](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/mcp-server.zh-CN.md) · [运行观测](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/observability.zh-CN.md) · [行为评测](https://github.com/BigLeopardCat/Lunima/blob/main/sdk/python/docs/evaluation.zh-CN.md)
