"""Draft replies from Tencent group mentions in an independent Lunima host."""

import hashlib
import json
from collections.abc import Collection, Mapping
from pathlib import Path

import botpy
from botpy.message import GroupMessage
from lunima import (
    Context,
    Decision,
    Grant,
    ModelInput,
    Runtime,
    Task,
    Tool,
    ToolCall,
    ToolDefinition,
)

READ_GUIDE = "group_guide.read"


def draft_runtime(database: Path, app_id: str, guides: Mapping[str, str]) -> Runtime:
    """Connect a deterministic model to the host's read-only group guides."""
    guides = dict(guides)

    def read_guide(call: ToolCall) -> str:
        if (call.context.tenant, call.context.subject, call.context.conversation) != (
            f"qq:{app_id}",
            call.resource,
            call.resource,
        ):
            raise PermissionError("Group guide is outside the QQ principal's scope")
        return guides[call.resource]

    def draft(task: ModelInput) -> Decision:
        if task["observations"]:
            return Decision.complete(task["observations"][-1]["output"])
        return Decision.call(READ_GUIDE, task["context"]["conversation"], {})

    return Runtime(
        sqlite=database,
        model=draft,
        workers=2,
        tools={
            READ_GUIDE: Tool(
                read_guide,
                resources=guides.keys(),
                definition=ToolDefinition(
                    description="Read the sample guide for the current QQ group.",
                    input_schema={"type": "object", "additionalProperties": False},
                    effect="read",
                    receipt="Returns the configured guide text.",
                ),
            )
        },
    )


class QQDraftClient(botpy.Client):
    def __init__(self, runtime: Runtime, app_id: str, groups: Collection[str]) -> None:
        super().__init__(intents=botpy.Intents(public_messages=True), bot_log=False)
        self.runtime = runtime
        self.app_id = app_id
        self.groups = frozenset(groups)

    async def on_group_at_message_create(self, message: GroupMessage) -> Task | None:
        """Admit a group mention and return its draft task to the host."""
        group, message_id, content = message.group_openid, message.id, message.content
        if not isinstance(group, str) or group not in self.groups:
            return None
        if not isinstance(message_id, str) or not message_id.strip():
            return None
        if not isinstance(content, str) or not content.strip():
            return None

        # The app ID comes from host configuration. QQ supplies the group and message ID.
        context = Context(f"qq:{self.app_id}", group, group, "qq-draft")
        # QQ's message ID identifies the mention even when the gateway envelope is replayed.
        scope = json.dumps([self.app_id, group, message_id]).encode("utf-8")
        command_id = "qq-group-mention:" + hashlib.sha256(scope).hexdigest()
        return await self.runtime.submit(
            context, content.strip(), command_id=command_id, grants=[Grant(READ_GUIDE, group)]
        )
