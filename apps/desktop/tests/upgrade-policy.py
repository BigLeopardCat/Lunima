"""Provision one approval rule with the baseline wheel before launching the old desktop."""

import asyncio
import sys
from pathlib import Path

from lunima import ApprovalRule, Context, Decision, Runtime


async def main(workspace):
    workspace.mkdir(exist_ok=True)
    async with Runtime(
        sqlite=workspace / "state.sqlite",
        model=lambda _: Decision.complete("fixture"),
        tools={},
    ) as runtime:
        policy = await runtime.set_approval_policy(
            Context("lunima-desktop", "workspace-owner", "fixture", "Lunima"),
            [ApprovalRule("conversation.publish")],
            expected_revision=0,
        )
        assert policy.revision == 1


if __name__ == "__main__":
    asyncio.run(main(Path(sys.argv[1])))
