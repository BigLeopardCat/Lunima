"""Run from an installed Lunima wheel. Uses an isolated SQLite file by default."""

import asyncio
import os
import tempfile
from pathlib import Path
from uuid import uuid4

from lunima import Context, Decision, Grant, Runtime, Tool


async def main(database):
    started, release = asyncio.Event(), asyncio.Event()

    def choose(task):
        if task["observations"]:
            return Decision.complete(task["observations"][-1]["output"])
        return Decision.act("ticket.lookup", "support", task["goal"])

    async def lookup(call):
        if call.input == "查昨天的工单":
            started.set()
            await release.wait()
        return f"已查询：{call.input}"

    user = str(uuid4())
    alice = Context("demo", user, "orders", "support")
    bob = Context("demo", user, "billing", "support")
    grants = [Grant("ticket.lookup", "support")]
    async with Runtime(
        **database,
        workers=2,
        model=choose,
        tools={"ticket.lookup": Tool(lookup, overlap_revisions=True)},
    ) as runtime:
        first = await runtime.submit(alice, "查昨天的工单", grants=grants)
        await asyncio.wait_for(started.wait(), 10)
        second = await runtime.submit(bob, "查退款进度", grants=grants)
        print((await second.wait(timeout=10))["artifact"])
        receipt = await first.steer("只看未解决的记录", version=1)
        print(
            f"目标版本 {receipt['version']}，收到指令时仍在途 {receipt['steering']['in_flight']} 项"
        )
        updated = await first.wait(timeout=10)
        assert updated["state"] == "completed" and updated["artifact"].endswith("只看未解决的记录")
        assert not release.is_set()
        print(updated["artifact"])
        release.set()
        # Observe the original tool's receipt so the example also exercises late completion.
        async with asyncio.timeout(10):
            while (await first.snapshot()).get("pending_receipts"):
                await asyncio.sleep(0.02)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="lunima-support-") as directory:
        url = os.environ.get("LUNIMA_EXAMPLE_DATABASE_URL")
        asyncio.run(main({"postgres": url} if url else {"sqlite": Path(directory) / "support.db"}))
