# Python 公共 API

[English](api.md) · 简体中文

从 `lunima` 顶层导入运行时、任务、扩展对象、异常和类型。Python 与原生执行进程之间的标准流协议随 wheel 配套分发。SDK 的版本可用 `importlib.metadata.version("lunima")` 读取。

## 生命周期与上下文

`async with Runtime(model=..., tools=..., sqlite=...)` 创建一个运行时所有者。数据库也可以用 `postgres=...` 指定。可配置 1 至 256 个执行槽。宿主在同一个事件循环里共享 Runtime，每个已登录用户的请求携带宿主生成的 `Context(tenant, subject, conversation, agent)`。多个服务实例接入同一库时，由应用把请求路由给该库的所有者。

`await runtime.submit(ctx, goal, grants=[...], command_id=...)` 在提交成功后返回 Task。调用方保存命令编号用于重投。同一上下文的相同提交可重复取得原任务，复用编号发送其他内容会产生 `Conflict`。修改状态时带上所见的目标版本。调用方传入的空白命令编号会产生 `ValueError`。

`Runtime(context_policy=ContextPolicy(...), ...)` 会为模型组装有预算限制的 `ModelInput["context_items"]` 数组。任务可以分别授权记忆主题、当前对话历史和指定文档集合。每项证据均包含当前修订与来源内位置。[带来源的上下文与文档检索](retrieval.zh-CN.md)

## 在模型回调中发现工具

`ToolCatalog.from_task(task)` 使用本次模型回调已获授权的结构化工具构造快照。搜索默认返回至多 5 个候选，可以将 `limit` 设为 1 至 20。每条摘要包含工具标识、简短说明和读写性质。

```python
from lunima import ToolCatalog

catalog = ToolCatalog.from_task(task)
matches = catalog.search("搜索当前文件夹里的文档", limit=3)
if len(matches) == 1:
    contract = catalog.describe(matches[0]["id"])
```

候选为空或不足以判断时，可以用 `page = catalog.names(limit=20)` 浏览当前可见的工具标识，选择相关标识展开，也可以按任务当前步骤重新搜索。名称按标识排序。用非空页的最后一个标识 `after=page[-1]` 继续翻页。读到末尾或游标未知时返回空页。

没有匹配时搜索返回空列表。按标识展开可得到完整说明、精确的输入 JSON Schema、读写性质和回执含义，未知标识返回 `None`。两步都仅读取本地元数据，并省略资源标识。宿主需要执行时，通过 `Decision.call` 提交选定工具、获准资源与参数，由 Core 在派发前核对当前任务、授权和参数。

## 接入 Chat Completions 模型

`lunima.chat_completions.ChatCompletionsModel` 使用 Python 标准库。把服务的基础地址、模型 ID 和该服务签发的密钥交给适配器。它向指定地址下的 `/chat/completions` 发起请求。DeepSeek 官方地址可填 `https://api.deepseek.com/v1`，OpenCode Go 的 Chat Completions 地址可填 `https://opencode.ai/inference/go/openai/v1`。远端服务使用 HTTPS，回环测试可用 HTTP。

```python
import os

from lunima import Runtime
from lunima.chat_completions import ChatCompletionsModel

model = ChatCompletionsModel(
    base_url=os.environ["MODEL_BASE_URL"],
    model=os.environ["MODEL_ID"],
    api_key=os.environ["MODEL_API_KEY"],
    timeout=30.0,
)
runtime = Runtime(
    sqlite="tasks.db",
    model=model,
    tools={},
    system_instructions="用中文回答。",
    completion=model.accept_text,
)
```

把注册好的 `Tool` 放进 `tools`，为工具提供 `ToolDefinition`，并在提交任务时指定 `grants`。每次规划只向模型发布当前获准的结构化工具，每个工具与资源组合有独立的函数名。宿主系统指令进入 system 消息，任务目标进入 user 消息，启用上下文策略时会附带选中的证据。后续规划能读到当前获准操作的参数和工具回执。字段校验失败时，内核会给出字段路径供模型重新提交参数。未知函数名会使任务失败。

每次回调执行一次非流式请求，只接受一次函数调用或一段完整文本。适配器使用 DeepSeek 官方的非思考模式。需要回传推理状态、并行函数调用、委派或请求交付审批等决定时，可编写自己的模型回调。工具执行前的宿主审批策略仍然生效。`model.accept_text` 接受模型生成的非空答复，包括直接回答或对回执的总结。需要核验证据或产物时，传入自己的 `completion` 判据。

模型回调遇到连接建立失败时抛出 `ModelNotSent`。请求发出后连接中断、HTTP 408 或 5xx 会抛出 `ModelOutcomeUnknown`，此时服务端可能已经处理请求。HTTP 429 会抛出 `ModelRateLimited`，数字形式的 `Retry-After` 秒数保留在异常文本中。适配器不自动重发或跟随重定向。每次远端规划都可能计费。

安装包含适配器的 wheel 后，在仓库根目录运行下列命令。测试使用本地 HTTP 模型服务与原生调度器，终端显示逐项结果。默认使用临时 SQLite；设置 `LUNIMA_TEST_DATABASE_URL` 可在专用 PostgreSQL 测试数据库执行同一套件。

```console
python -I -m unittest discover -s sdk/python/tests -p test_chat_completions.py -v
```

## 控制与阶段状态

- `await task.snapshot()` 返回类型化的 `Snapshot`，包括当前版本、观察、交付结果和事件游标。存在计划、协作者、进展或等待原因时会包含相应字段。模型根据快照返回下一项决定。
- `await task.steer(text, version=n)` 追加要求，`replace=True` 替换目标。返回的 `ControlReceipt` 记录新版本和在途动作。控制回执可以在全部工作槽忙碌时返回。
- `await task.reply(request, text, version=n)` 回复当前待答问题。`await task.decide(request, allow=True, version=n)` 批准一项具体交付。`await task.release(version=n)` 释放提交时设立的 `pause_before` 暂停点。`await task.set_priority(urgent=True, version=n)` 调整就绪优先级。
- `await task.wait(states=["waiting"], timeout=10)` 可以等待中间状态。任务到达终态时同样返回快照。等待超时引发 Python 的 `TimeoutError`，任务仍可通过编号继续观察。`await task.cancel(version=n)` 才是持久化的取消指令。

`Runtime(completion=policy, ...)` 接受签名为 `(Snapshot, str) -> None` 的同步判据或等价的异步函数，用于核验 `Decision.complete` 的候选内容和 `Decision.request_delivery` 的待交付产物。默认接受当前版本的原始工具输出。控制指令的响应与耗时验证独立。[完成判据示例](extensions.zh-CN.md#定义任务何时完成)

## 会话目录

`await runtime.conversations(ctx, limit=20)` 列出当前租户、用户和 Agent 的可见会话。每条记录包含 `conversation`、`title` 和最后一个可见任务的 `state`。标题最多 80 个字符，取自首个可见回合的原始目标。如果首个可见回合是已发布的后台发现，则取发现正文。未发布的后台检查对目录不可见。

目录按会话创建顺序从新到旧排列。继续翻页时，在同一身份下传入 `before=page["next_before"]`。游标是会话编号，`None` 表示已读完。页长范围为 1 至 100。游标指向未知或不可见会话时返回空页。追加回合会更新状态，已有会话的次序保持不变。宿主决定哪些目录项可以展示给模型。读取历史和委派工作各自使用对应的上下文和授权。

## 跨会话消息与回执

宿主可以为主人指定的收件会话登记 `Grant("conversation.send", "owner-directed")`。该授权允许向同一租户、主体和 Agent 的可见会话投递。宿主应在调用前核对主人选定的目标与正文。工具输入是仅含 `destination`（会话编号）和 `text`（原文）的 JSON 对象。目录读取与普通委派各自使用独立授权。

```python
import json


async def deliver(call):
    message = json.loads(call.input)
    return await runtime.send_conversation_message(
        call.context,
        call.task,
        version=call.version,
        operation=call.operation,
        destination=message["destination"],
        text=message["text"],
    )
```

返回值是收件会话的回合编号。Core 核对已派发动作、任务版本及正文，原子写入已完成的回合与回执。同一操作重放取得原编号。宿主恢复时可以调用 `await runtime.conversation_message_receipt(ctx, task_id, operation=operation_id)` 查询已提交的回合。尚无回执时返回 `None`。

目标会话历史中，该回合的 `origin` 为 `"message"`，`goal` 为正文，`received_at_ms` 为数据库记录的 Unix 毫秒时间。来源会话仍可见时附有 `source_conversation`。接收消息无需执行模型。现有任务继续原来的工作。宿主展示来源，并按来自其他会话的内容处理正文。用户在收件会话继续说话时使用正常的 `submit`。

## 恢复历史和事件

| 读取目标 | 如何继续 |
| --- | --- |
| 同一对话的可见任务 | `page = await runtime.history(ctx, limit=20)`。每页按创建时间从早到晚排列。传 `before=page["next_before"]` 取得更早的一页，返回 `None` 表示已读完。页长范围为 1 至 100 |
| 单个任务的事件 | `task = runtime.task(ctx, task_id)`。用 `await task.events(after=n)` 分页，或用 `async for event in task.stream(after=n)` 订阅。保存最后收到的 `event["sequence"]` 供重连 |

对话历史游标只在原租户、用户、会话和 Agent 范围内有效。新一轮任务可以通过 `before=当前任务编号` 获取先前可见回合，宿主决定哪些内容进入模型。按游标向前翻页期间新提交的回合会出现在重新读取的首页。事件订阅读取持久化记录，直到终态快照的游标；较晚到达的旧版本回执可从上次序号再查询。

## 错误和边界

`NotFound` 表示请求的记录在指定上下文中不可见。`Conflict` 表示命令编号或版本与已存状态冲突。两者均继承 `LunimaError`。模型和工具的执行结果通过任务状态、`problem` 和待核实回执呈现。应用关闭或重启后可重新打开运行时，读取原任务或核实尚未完成的动作。

Python 工具可以 `await call.progress(text)` 发布当前版本的阶段性内容。返回 `False` 表示该操作已经失去发布资格。与原生运行时交换的单条消息上限为 8 MiB。宿主可以在工具回执中保存较大产物的引用。[扩展与回执](extensions.zh-CN.md)
