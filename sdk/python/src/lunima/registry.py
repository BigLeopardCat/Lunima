"""Explicit composition of Python tool providers and installed extension packages."""

from collections.abc import Iterator, Mapping
from importlib.metadata import entry_points

from .contracts import Tool


class ToolRegistry(Mapping[str, Tool]):
    """Compose tools before opening a runtime. Registration grants no resource access."""

    def __init__(self, tools: Mapping[str, Tool] | None = None) -> None:
        self._tools: dict[str, Tool] = {}
        if tools is not None:
            self.include(tools)

    def __getitem__(self, name: str) -> Tool:
        return self._tools[name]

    def __iter__(self) -> Iterator[str]:
        return iter(self._tools)

    def __len__(self) -> int:
        return len(self._tools)

    def include(self, tools: Mapping[str, Tool]) -> None:
        """Add a provider's complete tool mapping, rejecting collisions atomically."""
        additions = dict(tools)
        for name, tool in additions.items():
            if (
                not isinstance(name, str)
                or not name
                or name.strip() != name
                or any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in name)
            ):
                raise ValueError(f"invalid tool name: {name!r}")
            if name in self._tools:
                raise ValueError(f"tool already registered: {name}")
            if not isinstance(tool, Tool) or not callable(tool.execute):
                raise TypeError(f"{name!r} must contain a Tool with an execute callback")
            if tool.reconcile is not None and not callable(tool.reconcile):
                raise TypeError(f"{name!r} has an invalid reconciliation callback")
        self._tools.update(additions)

    def load(self, name: str) -> None:
        """Load one explicitly selected factory from the `lunima.tools` entry point group."""
        matches = list(entry_points(group="lunima.tools", name=name))
        if len(matches) != 1:
            raise ValueError(
                f"expected one lunima.tools entry point named {name!r}, found {len(matches)}"
            )
        factory = matches[0].load()
        tools = factory()
        if not isinstance(tools, Mapping):
            raise TypeError(
                f"extension {name!r} must return a mapping of tool names to Tool instances"
            )
        self.include(tools)
