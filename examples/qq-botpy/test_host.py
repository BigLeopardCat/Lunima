"""Replay Tencent SDK events against a temporary native Lunima runtime."""

import asyncio
import tempfile
import unittest
from dataclasses import replace
from pathlib import Path

from botpy.connection import ConnectionState
from botpy.message import GroupMessage
from host import READ_GUIDE, QQDraftClient, draft_runtime
from lunima import Conflict, Grant, NotFound

APP = "sample-bot"
GUIDES = {"group-blue": "Blue office hours are at 10.", "group-green": "Green meets at 15."}


def parse_mention(
    client, group, *, content="office hours?", message_id="msg-1", event_id="event-1"
):
    emitted = []
    state = ConnectionState(lambda name, message: emitted.append((name, message)), client.api)
    state.parsers["group_at_message_create"](
        {
            "t": "GROUP_AT_MESSAGE_CREATE",
            "id": event_id,
            "d": {
                "group_openid": group,
                "id": message_id,
                "author": {"member_openid": "member-shared-in-fixtures"},
                "content": content,
            },
        }
    )
    [(name, message)] = emitted
    assert name == "group_at_message_create" and isinstance(message, GroupMessage)
    return message


class QQHostContract(unittest.IsolatedAsyncioTestCase):
    async def test_group_mentions_are_scoped_replayable_drafts(self):
        with tempfile.TemporaryDirectory() as temp:
            database = Path(temp) / "tasks.sqlite"
            async with draft_runtime(database, APP, GUIDES) as runtime:
                async with QQDraftClient(runtime, APP, GUIDES.keys()) as client:
                    blue, duplicate, green = await asyncio.gather(
                        client.on_group_at_message_create(parse_mention(client, "group-blue")),
                        client.on_group_at_message_create(
                            parse_mention(client, "group-blue", event_id="replayed-envelope")
                        ),
                        client.on_group_at_message_create(parse_mention(client, "group-green")),
                    )
                    self.assertEqual(blue.id, duplicate.id)
                    self.assertNotEqual(blue.id, green.id)
                    # The same message ID with a changed body cannot replace the original task.
                    with self.assertRaises(Conflict):
                        await client.on_group_at_message_create(
                            parse_mention(client, "group-blue", content="changed message")
                        )
                    for message in (
                        parse_mention(client, "unlisted-group"),
                        parse_mention(client, "group-blue", message_id=""),
                        parse_mention(client, "group-blue", content=" "),
                    ):
                        self.assertIsNone(await client.on_group_at_message_create(message))

                for task in (blue, green):
                    group = task.context.conversation
                    result = await task.wait(timeout=10)
                    self.assertEqual(result["state"], "completed", result["problem"])
                    self.assertEqual(result["artifact"], GUIDES[group])
                    self.assertEqual(
                        [row["output"] for row in result["observations"]], [GUIDES[group]]
                    )
                    trace = await task.trace()
                    dispatched = [row["operation"] for row in trace if row["kind"] == "dispatched"]
                    self.assertEqual(len(dispatched), 1)
                    self.assertIsNotNone(dispatched[0])
                    self.assertEqual(
                        [row["operation"] for row in trace if row["kind"] == "observed"], dispatched
                    )
                    history = await runtime.history(task.context)
                    self.assertEqual([turn["id"] for turn in history["turns"]], [task.id])

                blue_trace = await blue.trace()
                for foreign in (
                    green.context,
                    replace(blue.context, tenant="web"),
                    replace(blue.context, tenant="qq:other-bot"),
                ):
                    with self.assertRaises(NotFound):
                        await runtime.task(foreign, blue.id).snapshot()

                ungranted = await runtime.submit(
                    blue.context,
                    "read a different group",
                    grants=[Grant(READ_GUIDE, green.context.subject)],
                )
                self.assertEqual((await ungranted.wait(timeout=10))["state"], "failed")
                self.assertNotIn("dispatched", [row["kind"] for row in await ungranted.trace()])

            async with draft_runtime(database, APP, GUIDES) as runtime:
                async with QQDraftClient(runtime, APP, GUIDES.keys()) as client:
                    restored = await client.on_group_at_message_create(
                        parse_mention(client, "group-blue")
                    )
                    self.assertEqual(restored.id, blue.id)
                    self.assertEqual(await restored.trace(), blue_trace)

            other_bot = "other-bot"
            async with draft_runtime(database, other_bot, GUIDES) as runtime:
                async with QQDraftClient(runtime, other_bot, GUIDES.keys()) as client:
                    mention = await client.on_group_at_message_create(
                        parse_mention(client, "group-blue")
                    )
                    self.assertNotEqual(mention.id, blue.id)
                    self.assertEqual(
                        (await mention.wait(timeout=10))["artifact"], GUIDES["group-blue"]
                    )
