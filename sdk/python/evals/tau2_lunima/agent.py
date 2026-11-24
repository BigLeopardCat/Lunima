"""Run the upstream τ² agent protocol on one installed Lunima task per simulation."""

from __future__ import annotations

import asyncio
import json
from collections import deque
from pathlib import Path
from types import SimpleNamespace

from tau2.agent.llm_agent import LLMAgent
from tau2.data_model.message import (
    AssistantMessage,
    MultiToolMessage,
    SystemMessage,
    ToolMessage,
    UserMessage,
)
from tau2.data_model.message import ToolCall as TauCall
from tau2.utils.llm_utils import generate, to_tau2_messages

from lunima import Context, Decision, Grant, ModelInput, Runtime, Tool, ToolCall, ToolDefinition


def _visible(message):
    """Keep precisely the conversational fields, including the simulator's spoken text."""
    return message.model_dump(
        include={"role", "content", "tool_calls", "id", "requestor", "error"}, exclude_none=True
    )


class _Environment:
    """Let the official orchestrator decide when a proposed action actually executes."""

    def __init__(self, environment, agent):
        self._environment = environment
        self._agent = agent

    def __getattr__(self, name):
        return getattr(self._environment, name)

    def get_response(self, message: TauCall) -> ToolMessage:
        if message.requestor == "user":
            return self._environment.get_response(message)
        return self._agent.dispatch(message)


class LunimaAgent(LLMAgent):
    """Only the public policy, agent tools and agent-visible conversation enter inference."""

    def __init__(self, *, environment, sqlite, llm, llm_args=None, generate_message=generate):
        super().__init__(environment.get_tools(), environment.get_policy(), llm, llm_args)
        self.environment = _Environment(environment, self)
        self._upstream = environment
        self._generate = generate_message
        path = Path(sqlite)
        if path.exists():
            raise FileExistsError(f"An episode requires a fresh SQLite path: {path}")
        self._resource = environment.get_domain_name()
        tools = {}
        self._schemas = {}
        for tool in self.tools:
            schema = tool.openai_schema
            self._schemas[tool.name] = schema
            function = schema["function"]
            effect = environment.tools.tool_type(tool.name).value
            tools[tool.name] = Tool(
                self._execute,
                resources=(self._resource,),
                definition=ToolDefinition(
                    description=function["description"],
                    input_schema=function["parameters"],
                    effect=effect if effect in ("read", "write") else "unknown",
                    receipt="The upstream environment's response to this exact call.",
                ),
            )
        self._runtime = Runtime(
            sqlite=path,
            model=self._decide,
            tools=tools,
            workers=1,
            system_instructions=self.system_prompt,
            completion=lambda _snapshot, _candidate: None,
        )
        self._grants = [Grant(name, self._resource) for name in tools]
        self._runner = asyncio.Runner(loop_factory=asyncio.new_event_loop)
        self._task = None
        self._snapshot = None
        self._initial = []
        self._pending = deque()
        self._active_call = None
        self._last_message = None
        self._model_error = None
        self.audit = {
            "task_id": None,
            "assistant_turns": 0,
            "user_turns": 0,
            "operations": [],
            "rejections": [],
        }

    def __enter__(self):
        try:
            self._runner.run(self._runtime.__aenter__())
        except BaseException:
            self._runner.close()
            raise
        return self

    def __exit__(self, *exc):
        try:
            if self._task and self._snapshot and self._snapshot["state"] == "waiting":
                if exc[0] is None:
                    self._runner.run(self._exchange({"finish": True}))
                else:
                    self._runner.run(self._task.cancel(version=self._snapshot["version"]))
        finally:
            try:
                self._runner.run(self._runtime.__aexit__(*exc))
            finally:
                self._runner.close()

    def get_init_state(self, message_history=None):
        state = super().get_init_state(message_history)
        self._initial = [_visible(message) for message in state.messages]
        if state.messages and isinstance(state.messages[-1], AssistantMessage):
            self._pending.extend(state.messages[-1].tool_calls or [])
        return state

    def generate_next_message(self, message, state):
        incoming = message.tool_messages if isinstance(message, MultiToolMessage) else [message]
        self._runner.run(self._exchange({"received": [_visible(item) for item in incoming]}))
        response = self._last_message
        state.messages.extend([*incoming, response])
        self._pending = deque(response.tool_calls or [])
        self.audit["assistant_turns"] += 1
        self.audit["user_turns"] += isinstance(message, UserMessage)
        return response, state

    async def _exchange(self, command):
        if self._task is None:
            goal = json.dumps({"initial": self._initial, "command": command}, ensure_ascii=False)
            self._task = await self._runtime.submit(
                Context("tau2", "simulated-user", "episode", "lunima"), goal, grants=self._grants
            )
            self.audit["task_id"] = self._task.id
        else:
            question = self._snapshot["input_requests"][-1]
            await self._task.reply(
                question["id"],
                json.dumps(command, ensure_ascii=False),
                version=self._snapshot["version"],
            )
        self._snapshot = await self._task.wait(states=("waiting", "completed"))
        if self._model_error is not None:
            raise self._model_error
        expected = "completed" if "finish" in command else "waiting"
        if self._snapshot["state"] != expected:
            raise RuntimeError(f"Lunima episode {self._task.id}: {self._snapshot['problem']}")
        if expected == "waiting" and not any(
            wait["kind"] == "user_input" for wait in self._snapshot.get("waiting_on", [])
        ):
            raise RuntimeError(f"Unexpected wait in Lunima episode {self._task.id}")

    async def _decide(self, snapshot: ModelInput) -> Decision:
        goal = json.loads(snapshot["goal"])
        requests = snapshot.get("input_requests", [])
        command = json.loads(requests[-1]["reply"]) if requests else goal["command"]
        if "finish" in command:
            return Decision.complete("Simulation ended.")
        if "dispatch" in command:
            return self._tool_decision(snapshot, command)

        # Rebuild the agent context from the native task, including the authorized tool
        # messages the orchestrator delivered. Its task specification never enters here.
        history = list(goal["initial"])
        history.extend(goal["command"].get("received", []))
        for request in requests:
            question = json.loads(request["question"])
            if "assistant" in question:
                history.append(question["assistant"])
            history.extend(json.loads(request["reply"]).get("received", []))
        # Preserve upstream tool and property order in both benchmark arms. The
        # native round trip can reorder JSON objects while preserving their schema.
        visible = {item["tool"]: item for item in snapshot["tools"]}
        tools = []
        for name, schema in self._schemas.items():
            if name not in visible:
                continue
            function, item = schema["function"], visible[name]
            if (function["description"], function["parameters"]) != (
                item["description"],
                item["input_schema"],
            ):
                raise RuntimeError(f"The native tool contract changed for {name}")
            tools.append(SimpleNamespace(openai_schema=schema))
        messages = [SystemMessage(role="system", content=snapshot["system_instructions"])]
        try:
            self._last_message = self._generate(
                model=self.llm,
                messages=messages + to_tau2_messages(history),
                tools=tools,
                **self.llm_args,
            )
            self._last_message.validate()
        except Exception as error:
            # The runner needs the original provider exception to enforce a run-wide quota stop.
            self._model_error = error
            raise
        return Decision.ask(
            json.dumps({"assistant": _visible(self._last_message)}, ensure_ascii=False)
        )

    def dispatch(self, proposal: TauCall) -> ToolMessage:
        if not self._pending or self._pending[0] != proposal:
            raise ValueError("Upstream requested a different tool call than the agent proposed")
        self._pending.popleft()
        previous = self._snapshot or {}
        index = len(previous.get("observations", []))
        feedback = previous.get("tool_feedback") or {}
        self._active_call = proposal
        self._runner.run(
            self._exchange(
                {
                    "dispatch": proposal.model_dump(),
                    "previous_observations": index,
                    "previous_attempt": feedback.get("attempt", 0),
                }
            )
        )
        notice = json.loads(self._snapshot["input_requests"][-1]["question"])
        if "rejected" in notice:
            self.audit["rejections"].append({"id": proposal.id, "tool": proposal.name, **notice})
            return ToolMessage(
                role="tool",
                id=proposal.id,
                requestor="assistant",
                content=notice["rejected"],
                error=True,
            )
        observation = self._snapshot["observations"][index]
        action = observation["action"]
        if (action["tool"], action["resource"], json.loads(action["input"])) != (
            proposal.name,
            self._resource,
            proposal.arguments,
        ):
            raise RuntimeError("Persisted action does not match the upstream proposal")
        receipt = json.loads(observation["output"])
        result = ToolMessage.model_validate(receipt["response"])
        if result.id != proposal.id or result.requestor != "assistant":
            raise RuntimeError("Persisted response does not match the upstream call ID")
        self.audit["operations"].append(
            {
                "operation": receipt["operation"],
                "id": proposal.id,
                "tool": proposal.name,
                "error": result.error,
            }
        )
        return result

    def _tool_decision(self, snapshot, command):
        proposal = command["dispatch"]
        if len(snapshot["observations"]) > command["previous_observations"]:
            return Decision.ask('{"observed":true}')
        feedback = snapshot.get("tool_feedback") or {}
        if feedback.get("attempt", 0) > command["previous_attempt"]:
            reason = "Invalid tool arguments: " + json.dumps(feedback["issues"], ensure_ascii=False)
        elif proposal["name"] not in {tool["tool"] for tool in snapshot["tools"]}:
            reason = f"Tool unavailable: {proposal['name']}"
        else:
            return Decision.call(proposal["name"], self._resource, proposal["arguments"])
        return Decision.ask(json.dumps({"rejected": reason}, ensure_ascii=False))

    async def _execute(self, call: ToolCall) -> str:
        proposal = self._active_call
        if proposal is None or (call.tool, call.resource, json.loads(call.input)) != (
            proposal.name,
            self._resource,
            proposal.arguments,
        ):
            raise RuntimeError("Lunima dispatch does not match the orchestrator's current call")
        result = self._upstream.get_response(proposal)
        return json.dumps(
            {"operation": call.operation, "response": result.model_dump()}, ensure_ascii=False
        )
