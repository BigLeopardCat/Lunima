"""Budgeted, source-attributed evidence for a model callback."""

from __future__ import annotations

import asyncio
import inspect
import json
from collections.abc import Awaitable, Callable, Sequence
from dataclasses import dataclass
from typing import Protocol

from .contracts import Context, ContextItem, ConversationPage, Grant, ModelInput


@dataclass(frozen=True)
class CollectionScope:
    tenant: str
    subject: str
    agent: str
    collection: str

    @classmethod
    def for_context(cls, context: Context, collection: str) -> CollectionScope:
        return cls(context.tenant, context.subject, context.agent, collection)


@dataclass(frozen=True)
class Passage:
    scope: CollectionScope
    source: str
    location: str
    revision: int
    text: str


@dataclass(frozen=True)
class RetrievalRequest:
    context: Context
    collections: tuple[str, ...]
    query: str
    limit: int


Retriever = Callable[[RetrievalRequest], Sequence[Passage] | Awaitable[Sequence[Passage]]]


class _History(Protocol):
    def __call__(self, ctx: Context, *, before: str, limit: int) -> Awaitable[ConversationPage]: ...


@dataclass(frozen=True)
class ContextPolicy:
    """Opt in to contextual evidence. Budget counts the compact UTF-8 JSON evidence array."""

    retriever: Retriever | None = None
    max_bytes: int = 8192
    max_passages: int = 5
    history_turns: int = 4

    def __post_init__(self) -> None:
        if not 2 <= self.max_bytes <= 1024 * 1024:
            raise ValueError("max_bytes must be between 2 and 1048576")
        if not 0 <= self.max_passages <= 100 or not 0 <= self.history_turns <= 100:
            raise ValueError("max_passages and history_turns must be between 0 and 100")

    async def assemble(self, task: ModelInput, history: _History) -> None:
        """Populate an individual model callback from its current authorized snapshot."""
        ctx = Context(**task["context"])
        grants = {(g["tool"], g["resource"]) for g in task.get("grants", [])}
        collections = tuple(
            sorted(resource for tool, resource in grants if tool == "context.retrieve")
        )
        items: list[ContextItem] = []
        remaining = self.max_bytes - 2

        def add(item: ContextItem) -> None:
            nonlocal remaining
            if not item["text"] or len(item["text"]) > remaining:
                return
            size = len(json.dumps(item, ensure_ascii=False, separators=(",", ":")).encode("utf-8"))
            cost = size + bool(items)
            if cost <= remaining:
                items.append(item)
                remaining -= cost

        # Core has already checked the memory topic grant and selected the current revision.
        # Drop the unbudgeted copy from this callback. The durable snapshot is independent.
        for memory in task.pop("memories", []):
            scope = memory.get("scope", "subject")
            if scope not in ("subject", "conversation"):
                continue
            if scope == "conversation" and memory["source_conversation"] != ctx.conversation:
                continue
            grant = Grant.memory_topic(memory["topic"], scope=scope)
            if (grant.tool, grant.resource) in grants:
                item: ContextItem = {
                    "kind": "memory",
                    "source": memory["source_task"],
                    "location": f"{memory['topic']}/{memory['key']}",
                    "revision": memory["revision"],
                    "conversation": memory["source_conversation"],
                    "text": memory["value"],
                }
                if scope == "conversation":
                    item["scope"] = "conversation"
                add(item)
        if self.retriever is not None and self.max_passages and collections and remaining:
            request = RetrievalRequest(ctx, collections, task["goal"], self.max_passages)
            result = await asyncio.to_thread(self.retriever, request)
            passages = await result if inspect.isawaitable(result) else result
            scopes = {CollectionScope.for_context(ctx, collection) for collection in collections}
            seen = set()
            for passage in passages:
                if passage.scope not in scopes:
                    continue
                identity = (passage.scope, passage.source, passage.location)
                if identity in seen:
                    continue
                if not passage.source or not passage.location or passage.revision < 1:
                    raise ValueError("a passage requires a source, location and positive revision")
                seen.add(identity)
                add(
                    {
                        "kind": "passage",
                        "source": passage.source,
                        "location": passage.location,
                        "collection": passage.scope.collection,
                        "revision": passage.revision,
                        "text": passage.text,
                    }
                )
                if len(seen) >= self.max_passages:
                    break
        if self.history_turns and ("context.history", ctx.conversation) in grants and remaining:
            # Private research does not have a visible conversation-history cursor until published.
            if not task.get("background_check"):
                page = await history(ctx, before=task["id"], limit=self.history_turns)
                for turn in reversed(page["turns"]):
                    for location, value in (("goal", turn["goal"]), ("artifact", turn["artifact"])):
                        if value:
                            add(
                                {
                                    "kind": "history",
                                    "source": turn["id"],
                                    "location": "received_message"
                                    if turn["origin"] == "message"
                                    else location,
                                    "revision": turn["version"],
                                    "conversation": ctx.conversation,
                                    "text": value,
                                }
                            )
        task["context_items"] = items
