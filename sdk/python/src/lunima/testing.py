"""Conformance checks for a provider wired to a test account or local fixture."""

from collections.abc import Callable
from dataclasses import dataclass
from pathlib import Path
from tempfile import TemporaryDirectory
from typing import Any
from uuid import uuid4

from .contracts import ApprovalRule, Context, Decision, Grant, ModelInput, Tool
from .runtime import Runtime


@dataclass(frozen=True)
class ToolContractCase:
    name: str
    resource: str
    invalid: Any
    expected_path: str
    valid: Any
    accepts_receipt: Callable[[str], bool]


async def check_tool_contract(
    tool: Tool, case: ToolContractCase, *, postgres: str | None = None
) -> str:
    """Run one approved fixture call and return its stable operation ID for ledger verification."""
    if tool.definition is None:
        raise ValueError("a conformance case requires a tool definition")
    ctx = Context("conformance", str(uuid4()), "contract", "reviewer")
    grant = Grant(case.name, case.resource)

    def model(task: ModelInput) -> Decision:
        if task["observations"]:
            return Decision.complete(task["observations"][0]["output"])
        granted = [(item["tool"], item["resource"]) for item in task.get("tools", [])]
        if granted != [(grant.tool, grant.resource)]:
            raise AssertionError("the model did not receive the expected scoped definition")
        feedback = task.get("tool_feedback")
        if feedback and case.expected_path not in [i["path"] for i in feedback["issues"]]:
            raise AssertionError("the rejected proposal did not identify the expected field")
        return Decision.call(grant.tool, grant.resource, case.valid if feedback else case.invalid)

    with TemporaryDirectory() as directory:
        async with Runtime(
            sqlite=None if postgres else Path(directory) / "provider.sqlite",
            postgres=postgres,
            model=model,
            tools={grant.tool: tool},
            workers=1,
        ) as runtime:
            await runtime.set_approval_policy(ctx, [ApprovalRule(grant.tool)], expected_revision=0)
            task = await runtime.submit(ctx, "Verify the fixture tool", grants=[grant])
            held = await task.wait(states=["waiting", "failed", "completed"], timeout=15)
            approvals = [r for r in held.get("waiting_on", []) if r["kind"] == "action_approval"]
            before = [event["kind"] for event in await task.trace()]
            if (
                len(approvals) != 1
                or before.count("tool_input_rejected") != 1
                or "dispatched" in before
            ):
                raise AssertionError("expected a corrected proposal held before its first dispatch")
            await task.review_action(approvals[0]["request"], allow=True, version=held["version"])
            final = await task.wait(timeout=15)
            if (
                final["state"] != "completed"
                or final["artifact"] is None
                or not case.accepts_receipt(final["artifact"])
            ):
                raise AssertionError("the provider's receipt did not meet the fixture contract")
            operations = [
                event["operation"] for event in await task.trace() if event["kind"] == "dispatched"
            ]
            if len(operations) != 1 or not operations[0]:
                raise AssertionError("expected exactly one operation ID")
            return operations[0]
