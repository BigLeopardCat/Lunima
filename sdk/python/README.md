# Lunima Python SDK

在 Python 3.11 及以上版本中用 `async with Runtime(...)` 启动实际的 Lunima Core。模型回调读取任务快照，返回下一项决定。工具回调接收宿主授权的资源、输入和稳定的操作编号。桌面和 Python 共用 Rust 的调度、回执、权限检查、记忆和恢复语义。

## 安装和运行

在仓库根目录用 Rust 1.92+、当前平台的 C 编译工具和 Python 构建 wheel。构建依赖是 setuptools 和 wheel。目标机器安装匹配平台的 wheel 后，只需 Python 运行时。

```console
python -m pip wheel --no-deps --wheel-dir target/python-dist ./sdk/python
python -m pip install --no-index --find-links target/python-dist lunima
python sdk/python/examples/support.py
```

示例模拟两张客服工单。第一张查询被刻意挂起，第二张仍能交付。用户向第一张追加要求后，修订版先于旧查询完成。示例用临时 SQLite 文件运行，也可通过 `LUNIMA_EXAMPLE_DATABASE_URL` 选择专用 PostgreSQL 数据库。[可运行示例](examples/support.py)

```python
from lunima import Context, Decision, Grant, Runtime, Tool

async def choose(task):
    if task["observations"]:
        return Decision.complete(task["observations"][-1]["output"])
    return Decision.act("ticket.lookup", "support", task["goal"])

async def lookup(call):
    return f"工单状态为待回复。查询内容为 {call.input}"

async def handle():
    ctx = Context("acme", "user-7", "support-chat", "assistant")
    async with Runtime(sqlite="support.db", workers=4, model=choose,
                       tools={"ticket.lookup": Tool(lookup, overlap_revisions=True)}) as rt:
        task = await rt.submit(ctx, "查工单状态", grants=[Grant("ticket.lookup", "support")])
        return (await task.wait(timeout=10))["artifact"]
```

## 接入网站或其他宿主

- 在应用生命周期内打开一个 Runtime，供多个请求和对话共用。每个数据库有一个调度器所有者和 1 至 256 个执行槽。Web 后端负责认证、限流和请求路由，从认证结果生成 `Context`、工具授权和可委派的 `Peer`。服务进程可以向同一个运行时提交并发请求。多实例部署需要把请求路由给该数据库的所有者。
- `await rt.submit(..., command_id=...)` 返回任务句柄。将任务编号和上下文保存在业务侧，重连后用 `rt.task(ctx, task_id)` 读取。网络请求重试应复用原命令编号。用 `await task.events(after=cursor)` 接续事件，或用 `task.stream(after=cursor)` 异步订阅。快照包含目标版本、当前计划、等待原因和已取得的工具回执。
- `await task.steer(text, version=n)` 追加要求，加 `replace=True` 可替换目标。内核先持久化回执。独立读取可显式开启 `overlap_revisions=True`。有空闲槽位时，新版本可以在旧调用返回前完成。外部写入默认等原操作核清。释放旧请求、取消任务或关闭宿主都无法撤销已经发生的外部写入。写入工具可通过 `Tool(..., reconcile=...)` 按 `call.operation` 核对原回执，再用 `task.recheck(operation)` 恢复。
- `Decision.plan` 修订依赖步骤，`Decision.delegate` 向已授权的对话提问，`Decision.ask` 挂起等待用户。挂起后执行槽可供其他任务使用。最终交付应引用已观察到的工具输出，例如模型生成文本可作为一个流式工具返回并由 `Decision.complete` 交付。工具可 `await call.progress(text)` 写入当前版本的阶段性内容。
- `rt.change_memory` 记录用户确认的偏好、纠正或遗忘，并以来源任务和预期版本校验写入。任务持有 `Grant("memory.recall", topic)` 时，会在快照中读到该主题的记忆。`rt.schedule(..., background=True)` 安排私下跟进，`Decision.conclude` 可以安静结束，或凭观察和通知授权向原会话发表发现。
- Python 启动 wheel 随附的本地 Rust 子进程。控制和模型、工具回调通过双向标准流复用，SQLite 或 PostgreSQL 由 Core 管理。同步回调在线程中执行，异步回调在宿主事件循环执行。单条消息上限为 8 MiB。关闭上下文会释放调度所有权，未完成的工具调用在重开后依宿主回执对账。该版本提供 Windows x64 本地验证，其他平台需构建与验证对应 wheel。
