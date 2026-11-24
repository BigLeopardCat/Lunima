"""Offline regression with the official airline environment and text orchestrator."""

import json
import unittest
from pathlib import Path
from tempfile import TemporaryDirectory

from tau2.data_model.message import AssistantMessage, ToolCall, UserMessage
from tau2.data_model.tasks import Task, UserScenario
from tau2.domains.airline.environment import get_environment
from tau2.orchestrator.orchestrator import Orchestrator
from tau2.user.base import STOP

from .agent import LunimaAgent


class ScriptedUser:
    def __init__(self, *messages):
        self.messages = iter(messages)

    def get_init_state(self):
        return None

    def generate_next_message(self, message, state):
        return UserMessage(
            role="user",
            content=next(self.messages),
            cost=0,
            raw_data={"private": "PRIVATE_SCENARIO"},
        ), state


class AgentContract(unittest.TestCase):
    def setUp(self):
        self.environment = get_environment()
        self.user_id = next(iter(self.environment.tools.db.users))
        self.payments = self.environment.tools.db.users[self.user_id].payment_methods
        self.directory = TemporaryDirectory()
        self.addCleanup(self.directory.cleanup)
        self.sqlite = Path(self.directory.name) / "episode.sqlite"

    def simulate(self, model, user, max_steps=20):
        with LunimaAgent(
            environment=self.environment, sqlite=self.sqlite, llm="offline", generate_message=model
        ) as agent:
            task = Task(id="synthetic", user_scenario=UserScenario(instructions="PRIVATE_SCENARIO"))
            result = Orchestrator(
                domain="airline",
                task=task,
                agent=agent,
                user=user,
                environment=agent.environment,
                max_steps=max_steps,
            ).run()
        return result, agent.audit

    def test_stateful_write_read_and_invalid_call(self):
        amount = 17
        calls = [
            ToolCall(
                id="w",
                name="send_certificate",
                arguments={"user_id": self.user_id, "amount": amount},
            ),
            ToolCall(id="r", name="get_user_details", arguments={"user_id": self.user_id}),
        ]
        responses = iter(
            [
                AssistantMessage(
                    role="assistant",
                    tool_calls=[
                        ToolCall(
                            id="invalid",
                            name="send_certificate",
                            arguments={"user_id": self.user_id},
                        )
                    ],
                ),
                AssistantMessage(role="assistant", content="Confirm the amount?"),
                AssistantMessage(role="assistant", tool_calls=calls),
                AssistantMessage(role="assistant", content="The certificate was recorded."),
            ]
        )
        prompts = []
        expected_tools = [tool.openai_schema for tool in self.environment.get_tools()]

        def model(*, messages, tools, **kwargs):
            self.assertEqual(
                json.dumps(expected_tools), json.dumps([tool.openai_schema for tool in tools])
            )
            prompts.append([message.model_dump(exclude_none=True) for message in messages])
            self.assertNotIn("PRIVATE_SCENARIO", json.dumps(prompts[-1]))
            return next(responses)

        before = set(self.payments)
        run, audit = self.simulate(model, ScriptedUser("Please help.", "Yes, 17.", STOP))
        self.assertEqual(run.termination_reason, "user_stop")
        self.assertEqual(len(set(self.payments) - before), 1)
        self.assertEqual(len(prompts), 4)
        self.assertIn("/amount", prompts[1][-1]["content"])
        self.assertEqual(
            [m["role"] for m in prompts[-1]],
            [
                "system",
                "user",
                "assistant",
                "tool",
                "assistant",
                "user",
                "assistant",
                "tool",
                "tool",
            ],
        )
        self.assertEqual([m["id"] for m in prompts[-1][-2:]], ["w", "r"])
        payment_id = (set(self.payments) - before).pop()
        self.assertEqual(
            json.loads(prompts[-1][-1]["content"])["payment_methods"][payment_id]["amount"], amount
        )
        self.assertTrue(audit["task_id"])
        self.assertEqual([op["id"] for op in audit["operations"]], ["w", "r"])
        self.assertEqual(len({op["operation"] for op in audit["operations"]}), 2)
        self.assertEqual([row["id"] for row in audit["rejections"]], ["invalid"])

    def test_step_limit_before_environment_turn_has_no_side_effect(self):
        def model(**kwargs):
            return AssistantMessage(
                role="assistant",
                tool_calls=[
                    ToolCall(
                        id="unexecuted",
                        name="send_certificate",
                        arguments={"user_id": self.user_id, "amount": 7},
                    )
                ],
            )

        before = set(self.payments)
        run, audit = self.simulate(model, ScriptedUser("Start."), max_steps=2)
        self.assertEqual(run.termination_reason, "max_steps")
        self.assertEqual(before, set(self.payments))
        self.assertEqual(audit["operations"], [])

    def test_provider_exception_reaches_runner_once(self):
        attempts = []
        failure = TimeoutError("provider unavailable")

        def model(**kwargs):
            attempts.append(1)
            raise failure

        with self.assertRaises(TimeoutError) as caught:
            self.simulate(model, ScriptedUser("Start."))
        self.assertIs(caught.exception, failure)
        self.assertEqual(len(attempts), 1)
