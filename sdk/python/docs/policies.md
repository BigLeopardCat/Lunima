# System instructions and human approval

English · [简体中文](policies.zh-CN.md)

The model adapter receives system instructions from the host. Before dispatching a tool, Core checks persisted rules to determine whether a person must approve the action. The Python host constructs a `Context` from an authenticated session and decides who can edit policies, view action details, and record a decision.

## Providing system instructions

Pass `Runtime(..., system_instructions="...")` for one instruction shared by the runtime. For tenant- or agent-specific instructions, pass a synchronous or asynchronous function that takes a `Context` and returns text or `None`. The SDK resolves it before every model call and sets the optional `system_instructions` field on `ModelInput`. Route it through the provider's system-instruction field or system role. User goals and tool data have their own input channels.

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

Call the provider with these messages inside the host's `model(request)` callback and return a `Decision`. The example maps the system role and current goal. A full adapter can also supply observations, plans, or authorized memory as needed. Existing callbacks that accept `Snapshot` continue to work.

The host supplies instructions again after restart. Each model call uses the configuration resolved at that time. The SDK keeps this field out of persisted tasks, public snapshots, history, and events. Instructions that the host sends to a provider are visible to that provider.

## Configuring approval for a principal

Policies are scoped to `tenant + subject` and cover the principal's conversations, delegated agents, and scheduled tasks. `ApprovalRule("record.write", "shared")` matches one exact tool and resource. Omit the resource to match that tool on all resources. An unconfigured policy starts at revision 0 with an empty rule set.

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

The selected SQLite or PostgreSQL store persists the configuration. Concurrent edits based on a stale revision raise `Conflict`. The host supplies the principal and grants. Core verifies the goal version, the grant for the specific resource, and the installed tool's availability before it checks the approval policy. SDK task operations carry identity scope. The unscoped Rust local administration API has no principal policy.

Python tools can use `Tool(..., resources=("shared",))` to limit the available resources. If the host mistakenly grants `Grant("record.write", "other")`, a proposal targeting `other` still fails before approval or dispatch. Changes to the resource set preserve receipt lookup under the original operation ID. [Tool resource scope](extensions.md#registering-local-providers)

## Reviewing an action

A matching rule puts the task in `waiting` and frees its execution slot. The inbox receives `action_approval_requested`. Read `waiting_on` from the task snapshot and locate the entry with `kind == "action_approval"`. It contains the request ID (`request`), policy revision, and the exact `action`. Show the tool, resource, and input to an authorized person. After receiving their answer for this specific request, submit it with the following function.

```python
from lunima import ActionReview, Task


async def record_decision(
    task: Task, review: ActionReview, version: int, user_allowed: bool, command_id: str
):
    return await task.review_action(
        review["request"], allow=user_allowed, version=version, command_id=command_id
    )
```

Approval covers one task, goal version, tool, resource, and input. Proposing an identical action again requires a fresh request. Core accepts decisions only within the original task's identity scope and records the authenticated subject in the decision event's `reviewed_by` field. On dispatch, the approval request ID becomes the operation ID, linking the decision, execution, result, and recovery after restart. A denial leaves the task waiting with `action_declined`. The user can revise or cancel it. Reuse the original `command_id` when resubmitting the same decision.

## Revisions and recovery

- Pending requests remain readable after restart. Policy changes apply to actions that have yet to qualify for dispatch. Removing a rule leaves requests already awaiting a decision pending.
- Revising the goal, cancelling the task, or withdrawing a delegation invalidates approvals for undispatched actions from the old version. Already dispatched operations are reconciled using their original IDs and their receipts remain associated with the original version.
- The optional `pause_before` checkpoint pauses scheduling once. Releasing it still runs the tool approval check. A task with a required external delivery first presents its delivery request. Approval for that exact action can authorize dispatch.
- A private background check that proposes an action requiring human approval ends in a failed state to preserve the check's visibility rules. Internal memory access and conversation delivery use their respective Core authorization contracts.
- The Rust APIs are `Kernel::approval_policy`, `Kernel::set_approval_policy`, and the scoped `Control::ReviewAction`. A database using tool approvals requires a runtime that understands these policies.

Executor tests cover restarting after approval but before dispatch, and revising an approved goal. SDK tests cover instruction scoping, concurrent policy edits, repeated calls with identical inputs, denial, restarts, delegation, and scheduled checks. [Rust contract tests](https://github.com/BigLeopardCat/Lunima/blob/main/crates/lunima-core/tests/agent_runtime/approval.rs) · [SDK tests](../tests/test_policies.py)
