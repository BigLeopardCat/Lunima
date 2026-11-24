"""Optional lexical discovery over the structured tools in one model callback."""

from __future__ import annotations

import re
from bisect import bisect_right
from copy import deepcopy
from typing import Any, Literal, TypedDict

from ._lexical import terms
from .contracts import ModelInput


class ToolSummary(TypedDict):
    id: str
    description: str
    effect: Literal["read", "write", "unknown"]


class ToolDescription(ToolSummary):
    input_schema: dict[str, Any]
    receipt: str


def _check_limit(limit: int) -> None:
    if type(limit) is not int or not 1 <= limit <= 20:
        raise ValueError("limit must be an integer from 1 to 20")


class ToolCatalog:
    """A snapshot of provider metadata. Rebuild it for each authorized model input."""

    def __init__(self) -> None:
        self._tools: dict[str, ToolDescription] = {}
        self._index: dict[str, set[str]] = {}
        self._names: tuple[str, ...] = ()

    @classmethod
    def from_task(cls, task: ModelInput) -> ToolCatalog:
        """Include each granted tool once across its resources. Opaque tools have no entry."""
        catalog = cls()
        for tool in task.get("tools", []):
            name = tool["tool"]
            definition = ToolDescription(
                id=name,
                description=tool["description"],
                effect=tool["effect"],
                input_schema=deepcopy(tool["input_schema"]),
                receipt=tool["receipt"],
            )
            if name in catalog._tools:
                if catalog._tools[name] != definition:
                    raise ValueError(f"conflicting definitions for tool {name!r}")
                continue
            catalog._tools[name] = definition
            catalog._index[name] = set(terms(name)) | set(terms(definition["description"]))
            properties = definition["input_schema"].get("properties")
            if isinstance(properties, dict):
                for field in properties:
                    catalog._index[name].update(terms(field))
        catalog._names = tuple(sorted(catalog._tools))
        return catalog

    def names(self, after: str | None = None, limit: int = 20) -> list[str]:
        """Page through visible IDs in stable order. Pass the last ID as the next cursor."""
        _check_limit(limit)
        if after is not None and after not in self._tools:
            return []
        start = bisect_right(self._names, after) if after is not None else 0
        return list(self._names[start : start + limit])

    def search(self, query: str, limit: int = 5) -> list[ToolSummary]:
        """Return up to 20 compact summaries, ranking an exact ID before lexical matches."""
        _check_limit(limit)
        normalized = query.strip().casefold()
        requested = set(terms(re.sub(r"https?://[^\s]+", " url ", normalized)))
        ranked = []
        for name, indexed in self._index.items():
            exact = bool(normalized) and normalized == name.casefold()
            matches = len(requested & indexed)
            if exact or matches:
                ranked.append((not exact, -matches, name))
        result: list[ToolSummary] = []
        for _, _, name in sorted(ranked)[:limit]:
            tool = self._tools[name]
            summary = " ".join(tool["description"].split())
            if len(summary) > 160:
                summary = summary[:159] + "…"
            result.append(ToolSummary(id=name, description=summary, effect=tool["effect"]))
        return result

    def describe(self, tool_id: str) -> ToolDescription | None:
        """Return a detached full contract for a visible ID, or None for an unknown ID."""
        return deepcopy(self._tools.get(tool_id))
