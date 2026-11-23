# 系统指令与人工审批

[English](policies.md) · 简体中文

模型适配器接收宿主提供的系统指令。工具派发由 Core 按持久化规则判断是否需要人工批准。Python 宿主从已经认证的会话构造 `Context`，并决定谁可以修改配置、查看动作内容和作出批准。

## 系统指令怎样进入模型

`Runtime(..., system_instructions="...")` 为这个运行时使用同一份文本。需要分租户或分 Agent 配置时，传入一个接收 `Context` 的同步或异步函数。函数返回文本或 `None`。运行时在每次调用模型前解析一次，把结果放进 `ModelInput` 的可选字段 `system_instructions` 交给适配器。适配器使用供应商的系统指令字段或消息角色传递它，用户目标和工具资料通过各自的数据通道传递。

```python
from lunima import Context, ModelInput


def instructions(ctx: Context) -> str | None:
    if (ctx.tenant, ctx.agent) == ("work", "editor"):
        return "Use plain language. Ask which source to trust when accounts disagree."
    return None


def messages_for_provider(request: ModelInput) -> list[dict[str, str]]:
    messages = []
    if text := request.get("system_instructions"):
        messages.append({"role": "system", "content": text})
    messages.append({"role": "user", "content": request["goal"]})
    return messages
```

宿主在自己的 `model(request)` 回调中把这些消息交给模型供应商，然后返回一个 `Decision`。上例只演示系统角色与当前目标的映射。完整的适配器还应按任务需要传入观察、计划或获准的记忆。原有接受 `Snapshot` 的回调可以继续使用。

系统指令随宿主配置加载。进程重启后由宿主重新提供，后续模型调用会使用当时解析出的配置。SDK 不会把这一字段写入持久化任务、公共快照、历史或事件。宿主传给模型的指令也会对所选模型供应商可见。

## 为一个主体配置工具审批

审批策略以 `tenant + subject` 为范围，在该主体的对话、协作者和定时任务间生效。用 `ApprovalRule("record.write", "shared")` 指定一个工具和资源，省略资源则匹配该工具的所有资源。工具和资源按完整标识匹配。未配置策略时，初始修订号为 0，规则集为空。

```python
from lunima import ApprovalRule


async def configure(runtime, ctx):
    previous = await runtime.approval_policy(ctx)
    return await runtime.set_approval_policy(
        ctx,
        [ApprovalRule("record.write", "shared")],
        expected_revision=previous.revision,
    )
```

配置直接存入所选的 SQLite 或 PostgreSQL。并发编辑时，基于旧修订号的保存会收到 `Conflict`。主体、工具和资源授权由宿主提供。Core 先核验任务版本、具体资源的授权和工具可用性，再检查是否需要人工批准。SDK 的任务接口都携带身份范围。Rust 的无上下文本地管理入口没有主体策略。

Python 工具可以用 `Tool(..., resources=("shared",))` 显式限定可用资源。即使宿主误把 `Grant("record.write", "other")` 给了任务，针对 `other` 的提议也会在派发和审批前失败。改变名单后的历史回执仍通过原操作编号核实。[工具的资源范围](extensions.zh-CN.md#组合本地提供者)

## 处理一次审批

命中规则时，任务进入 `waiting`，释放执行槽。收件箱收到 `action_approval_requested`。读取任务快照里的 `waiting_on`，找到 `kind == "action_approval"` 的条目。它包含请求编号 `request`、策略修订号和完整的 `action`。宿主把工具、资源和输入呈现给有权限的用户。取得该用户对这一项请求的答复后，再调用下面的函数。

```python
from lunima import ActionReview, Task


async def record_decision(
    task: Task, review: ActionReview, version: int, user_allowed: bool, command_id: str
):
    return await task.review_action(
        review["request"], allow=user_allowed, version=version, command_id=command_id
    )
```

批准只覆盖这一项任务、目标版本、工具、资源和输入。再次提出完全相同的动作也要产生新请求。Core 只受理原任务身份范围内的批准，并在任务决定事件的 `reviewed_by` 字段记录已认证的主体。通过检查后，Core 将批准编号作为实际操作编号，用于关联派发、结果和重启后的核实。拒绝会留下 `action_declined` 等待原因，用户可修订或取消任务。重复提交同一决定时应沿用原 `command_id`。

## 修订、恢复与边界

- 已经保存的请求在重启后仍可读取。规则修改作用于尚未获得派发资格的新动作。删除规则时，先前挂起的请求仍需要明确处理。
- 目标修订、取消或撤回委派会废止旧版本尚未派发的批准。已经派发的操作按原编号核实外部结果，旧回执留在原版本。
- `pause_before` 是提交时可选的一次性调度暂停点。放行后仍会检查工具审批。指定外部交付的任务会先展示原有交付请求，对精确动作的交付批准可以直接用于派发。
- 私下后台检查若提出需要人工批准的动作，会以失败状态结束，保持后台任务的可见范围。内部记忆读取、会话投递等由各自的内核授权契约管理。
- Rust 的对应入口是 `Kernel::approval_policy`、`Kernel::set_approval_policy` 和带上下文的 `Control::ReviewAction`。启用了工具审批的数据库需要使用理解这套策略的运行时。

执行器测试覆盖批准后、派发前的进程重启，以及批准后的目标修订。SDK 测试覆盖系统指令的身份范围、策略并发编辑、同参数的重复调用、拒绝、任务重启、委派与定时检查。[Rust 契约](https://github.com/BigLeopardCat/Lunima/blob/main/crates/lunima-core/tests/agent_runtime/approval.rs) · [SDK 验收](../tests/test_policies.py)
