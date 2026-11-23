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

[任务与事件 API](api.zh-CN.md) · [可执行的轨迹验收](../tests/test_trace.py) · [行为评测](evaluation.zh-CN.md)
