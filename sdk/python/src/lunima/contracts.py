"""Public contracts between a Python host and the Lunima kernel."""

from __future__ import annotations

import json
from collections.abc import Awaitable, Callable, Collection, Mapping, Sequence
from dataclasses import dataclass, field
from typing import Any, Literal, NotRequired, TypedDict


class LunimaError(Exception):
    """A request was rejected by the runtime or its transport failed."""


class Conflict(LunimaError):
    """The expected version or a reused command ID conflicts with stored state."""


class NotFound(LunimaError):
    """No matching record is visible in the supplied context."""


class ModelRateLimited(LunimaError):
    """Raise from a model adapter when its provider explicitly rejects a call for rate limiting."""


TaskState = Literal["accepted", "running", "waiting", "completed", "failed", "cancelled"]


class Event(TypedDict):
    sequence: int
    kind: str
    detail: str


class TraceEvent(TypedDict):
    task: str
    sequence: int
    kind: str
    occurred_at_ms: int | None
    version: int | None
    operation: str | None


class SteeringReceipt(TypedDict):
    version: int
    mode: Literal["append", "replace"]
    text: str
    in_flight: int
    retained_peers: int
    withdrawn_peers: int


class ControlReceipt(TypedDict):
    command_id: str
    task: str
    version: int
    state: TaskState
    cursor: int
    steering: NotRequired[SteeringReceipt]


class ConversationTurn(TypedDict):
    id: str
    version: int
    state: TaskState
    origin: Literal["user", "agent", "follow_up", "finding", "message"]
    source_conversation: NotRequired[str]
    received_at_ms: NotRequired[int]
    goal: str | None
    artifact: str | None


class ConversationPage(TypedDict):
    turns: list[ConversationTurn]
    next_before: str | None


class ConversationSummary(TypedDict):
    conversation: str
    title: str
    state: TaskState


class ConversationDirectory(TypedDict):
    conversations: list[ConversationSummary]
    next_before: str | None


@dataclass(frozen=True)
class Context:
    tenant: str
    subject: str
    conversation: str
    agent: str


MemoryScope = Literal["subject", "conversation"]


@dataclass(frozen=True)
class Grant:
    tool: str
    resource: str

    @classmethod
    def memory_topic(cls, topic: str, *, scope: MemoryScope = "subject") -> Grant:
        """Recall a confirmed topic in the current subject or the current conversation."""
        tools = {"subject": "memory.recall", "conversation": "memory.recall_conversation"}
        return cls(tools[scope], topic)


@dataclass(frozen=True)
class ExecutionLimits:
    """Task-wide distinct tool operations and an absolute UTC deadline in milliseconds."""

    max_tool_calls: int | None = None
    deadline_ms: int | None = None

    def __post_init__(self) -> None:
        for value in (self.max_tool_calls, self.deadline_ms):
            if value is not None and (type(value) is not int or not 0 <= value <= 2**63 - 1):
                raise ValueError("execution limits must be nonnegative signed 64-bit integers")


class RuntimeMetrics(TypedDict):
    workers: int
    occupied_slots: int
    queued: int
    model_slots: int
    tool_slots: int
    model_calls: int
    tool_calls: int
    model_time_ms: int
    tool_time_ms: int


class FirstDispatchTiming(TypedDict):
    version: int
    admitted_at_ms: int | None
    worker_started_at_ms: int | None
    model_started_at_ms: int | None
    model_finished_at_ms: int | None
    model_elapsed_ms: int | None
    model_outcome: Literal["returned", "rate_limited", "timeout", "error"] | None
    dispatched_at_ms: int | None
    observed_at_ms: int | None


class _StoredLimits(TypedDict):
    max_tool_calls: int | None
    deadline_ms: int | None


@dataclass(frozen=True)
class QuietHours:
    start_minute: int
    end_minute: int
    utc_offset_minutes: int


@dataclass(frozen=True)
class ContactPolicy:
    minimum_interval_ms: int = 0
    quiet_hours: QuietHours | None = None


class ContactReceipt(TypedDict):
    topic: str
    event_id: str
    revision: int
    task: str | None
    decision: str
    decided_at_ms: int | None
    observation: int | None


@dataclass(frozen=True)
class Interest:
    goal: str
    grants: Sequence[Grant]
    contact: ContactPolicy = field(default_factory=ContactPolicy)


@dataclass(frozen=True)
class ApprovalRule:
    """Require a human decision for this tool on one resource, or on every resource."""

    tool: str
    resource: str | None = None


@dataclass(frozen=True)
class ApprovalPolicy:
    """Revisioned confirmation rules shared by a principal's conversations."""

    revision: int
    rules: tuple[ApprovalRule, ...]


@dataclass(frozen=True)
class Peer:
    conversation: str
    agent: str
    grants: Sequence[Grant] = ()
    label: str | None = None


class Action(TypedDict):
    tool: str
    resource: str
    input: str


class Observation(TypedDict):
    action: Action
    output: str


class Finding(TypedDict):
    key: str
    message: str
    observation: int


class _OperationWait(TypedDict):
    kind: Literal["prior_operation", "receipt_review"]
    operation: str


class _RequestWait(TypedDict):
    kind: Literal["user_input", "delivery_approval", "delivery_declined"]
    request: str


class _PeerWait(TypedDict):
    kind: Literal["peer_replies"]
    tasks: list[str]


class _CheckpointWait(TypedDict):
    kind: Literal["before_dispatch"]
    tool: str
    proposed_version: int


class _TimerWait(TypedDict):
    kind: Literal["timer"]
    key: str
    due_at_ms: int


class TaskTimer(TypedDict):
    key: str
    due_at_ms: int
    elapsed_at_ms: int | None


class FieldIssue(TypedDict):
    path: str
    expected: str


class ToolFeedback(TypedDict):
    tool: str
    resource: str
    attempt: int
    issues: list[FieldIssue]


class GrantedTool(TypedDict):
    tool: str
    resource: str
    description: str
    input_schema: dict[str, Any]
    effect: Literal["read", "write", "unknown"]
    receipt: str


class ActionReview(TypedDict):
    kind: Literal["action_approval", "action_declined"]
    request: str
    policy_revision: int
    action: Action


class _ExecutionLimitWait(TypedDict):
    kind: Literal["execution_limit"]
    reason: Literal["deadline", "max_tool_calls"]


WaitReason = (
    _OperationWait
    | _RequestWait
    | _PeerWait
    | _CheckpointWait
    | _TimerWait
    | _ExecutionLimitWait
    | ActionReview
)


class Snapshot(TypedDict):
    id: str
    goal: str
    version: int
    state: TaskState
    observations: list[Observation]
    artifact: str | None
    problem: str | None
    cursor: int
    context: dict[str, str]
    background_check: bool
    urgent: bool
    limits: NotRequired[_StoredLimits]
    grants: NotRequired[list[dict]]
    plan: NotRequired[dict]
    prior_plan: NotRequired[dict]
    waiting_on: NotRequired[list[WaitReason]]
    tool_feedback: NotRequired[ToolFeedback]
    timers: NotRequired[list[TaskTimer]]
    delegates: NotRequired[list[dict]]
    answers: NotRequired[list[dict]]
    input_requests: NotRequired[list[dict]]
    memories: NotRequired[list[dict]]
    delivery: NotRequired[dict]
    progress: NotRequired[str]
    pending_receipts: NotRequired[list[dict]]
    requested_by: NotRequired[str]


class ContextItem(TypedDict):
    kind: Literal["memory", "history", "passage"]
    source: str
    location: str
    revision: int
    text: str
    collection: NotRequired[str]
    conversation: NotRequired[str]
    scope: NotRequired[MemoryScope]


class ModelInput(Snapshot):
    """A model callback also sees the host's trusted instructions when configured."""

    system_instructions: NotRequired[str]
    context_items: NotRequired[list[ContextItem]]
    tools: NotRequired[list[GrantedTool]]


@dataclass(frozen=True)
class Decision:
    value: Any

    @classmethod
    def act(cls, tool: str, resource: str, text: str) -> Decision:
        return cls({"Act": {"tool": tool, "resource": resource, "input": text}})

    @classmethod
    def call(cls, tool: str, resource: str, arguments: Any) -> Decision:
        """Propose JSON arguments to a structured tool."""
        return cls.act(tool, resource, json.dumps(arguments, ensure_ascii=False, allow_nan=False))

    @classmethod
    def complete(cls, observed_output: str) -> Decision:
        """Propose an artifact to the host's completion policy."""
        return cls({"Complete": observed_output})

    @classmethod
    def ask(cls, question: str) -> Decision:
        return cls({"RequestInput": question})

    @classmethod
    def delegate(cls, questions: Sequence[dict[str, str]]) -> Decision:
        return cls({"Delegate": list(questions)})

    @classmethod
    def await_peers(cls) -> Decision:
        return cls("AwaitPeers")

    @classmethod
    def wait_until(cls, key: str, due_at_ms: int) -> Decision:
        """Release the worker until this goal version reaches a UTC Unix millisecond deadline."""
        return cls({"WaitUntil": {"key": key, "due_at_ms": due_at_ms}})

    @classmethod
    def plan(cls, revision: int, reason: str, steps: Sequence[dict]) -> Decision:
        return cls({"UpdatePlan": {"revision": revision, "reason": reason, "steps": list(steps)}})

    @classmethod
    def request_delivery(
        cls, artifact: str, tool: str, resource: str, text: str, purpose: str
    ) -> Decision:
        return cls(
            {
                "RequestDelivery": {
                    "artifact": artifact,
                    "purpose": purpose,
                    "action": {"tool": tool, "resource": resource, "input": text},
                }
            }
        )

    @classmethod
    def conclude(
        cls, *, finding: str | None = None, message: str = "", observation: int = 0
    ) -> Decision:
        evidence: Finding | None = (
            None
            if finding is None
            else {"key": finding, "message": message, "observation": observation}
        )
        return cls({"ConcludeCheck": evidence})


@dataclass(frozen=True)
class Reconciliation:
    value: Any

    @classmethod
    def applied(cls, output: str) -> Reconciliation:
        return cls({"Applied": output})

    @classmethod
    def safe_to_retry(cls) -> Reconciliation:
        return cls("SafeToRetry")

    @classmethod
    def unknown(cls, reason: str) -> Reconciliation:
        return cls({"Unknown": reason})


@dataclass(frozen=True)
class ToolCall:
    operation: str
    task: str
    version: int
    context: Context
    tool: str
    resource: str
    input: str
    progress: Callable[[str], Awaitable[bool]] = field(repr=False, compare=False)


@dataclass(frozen=True)
class ToolDefinition:
    description: str
    input_schema: dict[str, Any]
    effect: Literal["read", "write", "unknown"]
    receipt: str


@dataclass(frozen=True)
class Tool:
    """A host capability. Optional resources limit new dispatches to exact identifiers."""

    execute: Callable[[ToolCall], str | Awaitable[str]]
    overlap_revisions: bool = False
    reconcile: Callable[[ToolCall], Reconciliation | Awaitable[Reconciliation]] | None = None
    resources: Collection[str] | None = None
    definition: ToolDefinition | None = None

    def __post_init__(self) -> None:
        if self.resources is None:
            return
        if isinstance(self.resources, (str, bytes, Mapping)) or not isinstance(
            self.resources, Collection
        ):
            raise TypeError("resources must be a collection of exact resource identifiers")
        names = tuple(self.resources)
        for name in names:
            if (
                not isinstance(name, str)
                or not name
                or name.strip() != name
                or any(ord(char) < 32 or 127 <= ord(char) <= 159 for char in name)
            ):
                raise ValueError(f"invalid resource identifier: {name!r}")
        object.__setattr__(self, "resources", frozenset(names))


SystemInstructions = str | Callable[[Context], str | None | Awaitable[str | None]]
Model = Callable[[ModelInput], Decision | Awaitable[Decision]]
CompletionPolicy = Callable[[Snapshot, str], None | Awaitable[None]]
