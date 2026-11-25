# Extend models, tools, and completion policies

English · [简体中文](extensions.zh-CN.md)

A model is a function that takes a `Snapshot` and returns a `Decision`. The host can select a model strategy using `task["context"]["agent"]`. A tool receives a `ToolCall` and returns a string receipt. A completion policy validates a proposed artifact. Each of these callbacks can be synchronous or asynchronous.

## Defining when a task is complete

The default policy accepts an artifact that exactly matches one tool output from the current goal version. To combine observations, pass a policy such as `Runtime(completion=validate_summary, ...)`. This example requires exactly two observed texts and checks that the final artifact contains both in order, one per line.

```python
from lunima import Snapshot


def validate_summary(task: Snapshot, candidate: str) -> None:
    lines = [item["output"] for item in task["observations"]]
    if len(lines) != 2 or candidate != "\n".join(lines):
        raise ValueError("expected both observed lines in order")
```

Return `None` to accept the artifact. Raising an exception records the reason in that task version's `problem`. Validation runs outside a transaction and may run again after a restart. Keep it free of side effects such as sending mail or writing files. The user can revise or cancel a task during validation. For a required external delivery, the policy validates the proposed artifact first. After approval, the target tool's actual receipt completes the task. A private background check can use `Decision.conclude` to publish a finding or finish silently.

## Registering local providers

```python
from lunima import Tool, ToolCall, ToolRegistry


async def count_lines(call: ToolCall) -> str:
    return str(len(call.input.splitlines()))


def tools() -> dict[str, Tool]:
    return {"text.count_lines": Tool(count_lines, overlap_revisions=True, resources=("document",))}


registry = ToolRegistry()
registry.include(tools())
```

Constructing `Runtime(..., tools=registry)` takes a snapshot of the available tools. The model can propose `Decision.act("text.count_lines", "document", text)`. The host must also grant `Grant("text.count_lines", "document")` for this task. Tool names match exactly. When an inclusion contains a collision, the original registry is preserved. Namespaces can prevent collisions between packages.

`Tool(..., resources=("document", "archive"))` restricts dispatch to those two resources. Construction copies the collection. Resource identifiers are nonempty, case-sensitive strings with no surrounding whitespace or control characters. Names match literally, so `"files/*"` matches only that identifier. With `resources` omitted, task grants determine resource access. An empty collection disables new dispatches while retaining the ability to look up old receipts. Both the tool's resource set and the task's grant must allow an action. Core rejects a mismatch before recording a dispatch, requesting approval, or calling Python.

## Structured arguments and receipts

Attach a `ToolDefinition(description, input_schema, effect, receipt)` to a Python `Tool`. Use a JSON Schema object for the arguments. The receipt description states what a successful call proves. A mailbox read, for example, can state whether confirmed replies are included. Rust providers use `ToolRegistry::register_structured` with the `structured-tools` feature. The model sees descriptions for the tool and resource pairs granted to its task in `task["tools"]`.

Use `Decision.call(name, resource, arguments)` to propose JSON. A rejected proposal yields `tool_feedback` with a bounded list of JSON Pointer paths and expectations, such as `/body/content` and `required field`. For a forbidden object member, the pointer identifies the member even when its name contains a slash or tilde. At most eight field issues are returned per proposal. The model can correct its proposal before approval and dispatch. The third consecutive invalid proposal fails the current goal version. A corrected write still needs the host's configured approval. A write already dispatched keeps its original operation ID for receipt lookup after a timeout or restart.

The MCP client uses the remote input schema when its default argument mapper passes JSON through. A custom mapper can supply `MCPToolBinding.definition` for its local input shape. Hosts configure grants, approval and reconciliation for each binding. Provider authors can run `lunima.testing.check_tool_contract` with one invalid input, one valid input and a receipt predicate. It executes one approved fixture operation and returns the ID to compare with the provider's own ledger. [Working provider tests](../tests/test_tool_contract.py) · [MCP tests](../tests/test_mcp.py)

## Distributing a tool package

If the `tools` factory above lives in a Python package named `my_text_tools`, declare a standard entry point in that package's `pyproject.toml`.

```toml
[project.entry-points."lunima.tools"]
text = "my_text_tools:tools"
```

After installation, the host selects the package to load. The zero-argument factory returns a mapping of tool names to `Tool` objects. If multiple distributions declare the same entry point name, loading raises an error.

```python
from lunima import ToolRegistry

registry = ToolRegistry()
registry.load("text")
```

Plugin code runs with the permissions of the host Python process. Load distributions that the host trusts. Core checks task-level resource grants independently. [Python entry points](https://packaging.python.org/en/latest/specifications/entry-points/)

## Tools with external effects

A server can finish a write even when the caller times out. Send `call.operation` to the external service as an idempotency key. Provide a lookup callback with `Tool(execute, reconcile=lookup)` and check the receipt for the original operation ID and resource.

| Lookup result | Runtime behavior |
| --- | --- |
| `Reconciliation.applied(output)` | Records the verified result. The current version can continue its plan. |
| `Reconciliation.safe_to_retry()` | Allows another attempt with the same ID if the goal, task state, and grant still allow execution. A first-call timeout requires verification before retry. |
| `Reconciliation.unknown(reason)` | Preserves the original operation and reason for review. The host can later call `await task.recheck(operation)`. |

Use the default `overlap_revisions=False` for tools with external effects. A host can explicitly allow independent reads to overlap across goal versions. A provider upgrade should still recognize outstanding operation IDs. If the provider is temporarily missing, dispatched operations remain pending verification. Resolving one requires a receipt from the external system.

When a tool's `resources` shrink, `reconcile(call)` still receives the original `resource`, `context`, and `operation`. Use them to query the original provider's ledger. After a `safe_to_retry()` result, the scheduler checks the current resource set before dispatching again. A retired resource cannot be retried. [SDK regression coverage](../tests/test_extensions.py)
