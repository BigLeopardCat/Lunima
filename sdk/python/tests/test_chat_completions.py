"""Run the native scheduler against a deterministic loopback Chat Completions provider."""

import json
import os
import socket
import tempfile
import unittest
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from threading import Thread
from uuid import uuid4

from lunima import Context, Grant, ModelRateLimited, Runtime, Tool, ToolDefinition
from lunima.chat_completions import (
    ChatCompletionsModel,
    ModelNotSent,
    ModelOutcomeUnknown,
    ModelResponseError,
)


def choice(text=None, *, tool=None, args=None):
    message = {"role": "assistant", "content": text}
    if tool is not None:
        message["tool_calls"] = [
            {
                "type": "function",
                "id": "provider-call",
                "function": {"name": tool, "arguments": json.dumps(args)},
            }
        ]
    return {"choices": [{"finish_reason": "tool_calls" if tool else "stop", "message": message}]}


@contextmanager
def provider(respond, *, allow_clarification=False):
    requests = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            requests.append((self.path, self.headers.get("Authorization"), payload))
            status, headers, response = respond(payload)
            body = json.dumps(response).encode()
            self.send_response(status)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(body)))
            for name, value in headers.items():
                self.send_header(name, value)
            self.end_headers()
            self.wfile.write(body)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        worker = Thread(target=server.serve_forever, kwargs={"poll_interval": 0.02}, daemon=True)
        worker.start()
        try:
            yield (
                ChatCompletionsModel(
                    base_url=f"http://127.0.0.1:{server.server_port}/v1",
                    model="fixture",
                    api_key="fixture",
                    allow_clarification=allow_clarification,
                ),
                requests,
            )
        finally:
            server.shutdown()
            worker.join()


def peer_grant(agent, conversation, **extra):
    return {
        "tool": "agent.delegate",
        "resource": json.dumps(
            {"agent": agent, "conversation": conversation, "grants": [], **extra}
        ),
    }


class ChatCompletionsContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        self.store = {"postgres": url} if url else {"sqlite": Path(directory.name) / "runtime.db"}
        self.ctx = Context("fixture", str(uuid4()), "room", "agent")

    async def test_existing_peer_reads_status_and_returns_it_to_requester(self):
        from lunima import Peer

        operator = Context(self.ctx.tenant, self.ctx.subject, "ops-room", "operator")
        query = "Read the gateway status"
        calls = []

        def read_status(call):
            calls.append(call)
            return f"connected, sample {uuid4()}"

        def respond(payload):
            messages = payload["messages"]
            functions = [tool["function"] for tool in payload.get("tools", [])]
            if messages[-1]["role"] == "tool":
                content = messages[-1]["content"]
                if "Lunima destination: " in functions[0]["description"]:
                    content = json.loads(content)["reply"]
                result = choice(content)
            else:
                (function,) = functions
                args = (
                    {"question": query} if "Lunima destination: " in function["description"] else {}
                )
                result = choice(tool=function["name"], args=args)
            return 200, {}, result

        read = Grant("status.read", "gateway")
        capability = Tool(
            read_status,
            resources=[read.resource],
            definition=ToolDefinition(
                "Read gateway status", {"type": "object"}, "read", "Live status"
            ),
        )
        with provider(respond) as (model, requests):
            async with Runtime(
                **self.store, workers=1, model=model, tools={read.tool: capability}
            ) as rt:
                # Establish B as an independent conversation before A asks it for help.
                previous = await rt.submit(operator, query, grants=[read])
                await previous.wait(timeout=10)
                self.assertEqual(len(calls), 1)
                task = await rt.submit(
                    self.ctx,
                    "Ask the operator for the latest status",
                    peers=[Peer("ops-room", "operator", [read])],
                )
                result = await task.wait(timeout=10)
                self.assertEqual(result["state"], "completed", result.get("problem"))
                (peer,) = result["delegates"]
                child = await rt.task(operator, peer["task"]).snapshot()
                (observation,) = child["observations"]
                self.assertEqual(result["artifact"], observation["output"])
                self.assertEqual(peer["reply"], result["artifact"])
                self.assertEqual(result["observations"], [])
                self.assertEqual(child["requested_by"], task.id)
                self.assertEqual(
                    [(c.context, c.task) for c in calls],
                    [(operator, previous.id), (operator, peer["task"])],
                )
                self.assertEqual(len(requests), 6)

    async def test_resource_specific_calls_field_repair_receipt_and_synthesis(self):
        calls = []
        schema = {
            "type": "object",
            "properties": {"query": {"type": "string"}},
            "required": ["query"],
        }
        lookup = ToolDefinition("Look up a color", schema, "read", "Returns the stored color")

        def execute(call):
            calls.append((call.resource, json.loads(call.input), call.operation))
            return "blue"

        def respond(payload):
            public = next(
                f["function"]
                for f in payload["tools"]
                if json.loads(f["function"]["description"].rsplit("Lunima binding: ", 1)[1])[
                    "resource"
                ]
                == "public"
            )
            last = payload["messages"][-1]
            if last["role"] == "tool":
                result = choice("The stored color is blue.")
            else:
                value = "color" if "lunima_tool_feedback" in last["content"] else False
                result = choice(tool=public["name"], args={"query": value})
            return 200, {}, result

        resources = ["public", "team"]
        tools = {
            "color.lookup": Tool(execute, resources=resources, definition=lookup),
            "private.lookup": Tool(execute, definition=lookup),
        }
        with provider(respond) as (model, requests):
            async with Runtime(
                **self.store,
                model=model,
                tools=tools,
                system_instructions="Use the color registry.",
                completion=model.accept_text,
            ) as rt:
                task = await rt.submit(
                    self.ctx, "Which color?", grants=[Grant("color.lookup", r) for r in resources]
                )
                self.assertEqual(
                    (await task.wait(timeout=10))["artifact"], "The stored color is blue."
                )
                events = await task.trace()
        self.assertEqual([(r, v) for r, v, _ in calls], [("public", {"query": "color"})])
        self.assertTrue(calls[0][2])
        self.assertEqual(sum(e["kind"] == "tool_input_rejected" for e in events), 1)
        self.assertEqual(
            [(p, k) for p, k, _ in requests], [("/v1/chat/completions", "Bearer fixture")] * 3
        )
        first, repaired, last = [request[2] for request in requests]
        self.assertEqual(
            first["messages"],
            [
                {"role": "system", "content": "Use the color registry."},
                {"role": "user", "content": "Which color?"},
            ],
        )
        functions = [item["function"] for item in first["tools"]]
        self.assertEqual(len({f["name"] for f in functions}), 2)
        self.assertNotIn("private.lookup", json.dumps(requests))
        self.assertTrue(all(f["parameters"] == schema for f in functions))
        feedback = json.loads(repaired["messages"][-1]["content"])["lunima_tool_feedback"]
        self.assertEqual(
            (feedback["resource"], feedback["issues"][0]["path"]), ("public", "/query")
        )
        assistant, receipt = last["messages"][-2:]
        sent = assistant["tool_calls"][0]
        self.assertEqual(json.loads(sent["function"]["arguments"]), {"query": "color"})
        self.assertEqual(receipt, {"role": "tool", "tool_call_id": sent["id"], "content": "blue"})

    async def test_unadvertised_call_is_rejected_and_direct_answer_completes(self):
        calls = []

        def respond(payload):
            goal = payload["messages"][0]["content"]
            result = choice(tool="private.lookup", args={}) if goal == "guess" else choice("Hello.")
            return 200, {}, result

        definition = ToolDefinition("Private lookup", {"type": "object"}, "read", "A record")
        with provider(respond) as (model, requests):
            async with Runtime(
                **self.store,
                model=model,
                completion=model.accept_text,
                tools={"private.lookup": Tool(calls.append, definition=definition)},
            ) as rt:
                guess = await rt.submit(self.ctx, "guess")
                self.assertEqual((await guess.wait(timeout=10))["state"], "failed")
                self.assertIsNone((await guess.timing())["dispatched_at_ms"])
                direct = await rt.submit(self.ctx, "say hello")
                self.assertEqual((await direct.wait(timeout=10))["artifact"], "Hello.")
        self.assertEqual(calls, [])
        self.assertEqual(len(requests), 2)
        self.assertTrue(all("tools" not in payload for _, _, payload in requests))

    async def test_rate_limited_callback_records_one_request_and_no_dispatch(self):
        with provider(lambda _: (429, {"Retry-After": "5"}, {})) as (model, requests):
            async with Runtime(**self.store, model=model, tools={}) as rt:
                task = await rt.submit(self.ctx, "hello")
                self.assertEqual((await task.wait(timeout=10))["state"], "failed")
                timing = await task.timing()
                self.assertEqual(timing["model_outcome"], "rate_limited")
                self.assertIsNone(timing["dispatched_at_ms"])
            self.assertEqual(len(requests), 1)

    def test_provider_delivery_errors_are_distinct_without_retries(self):
        view = {"goal": "test", "observations": []}
        for status, error, pattern in [
            (429, ModelRateLimited, "Retry-After: 5"),
            (503, ModelOutcomeUnknown, "503"),
        ]:
            with (
                self.subTest(status=status),
                provider(lambda _: (status, {"Retry-After": "5"}, {})) as (model, requests),
            ):
                with self.assertRaisesRegex(error, pattern):
                    model(view)
                self.assertEqual(len(requests), 1)
        with socket.socket() as unused:
            unused.bind(("127.0.0.1", 0))
            port = unused.getsockname()[1]
            model = ChatCompletionsModel(
                base_url=f"http://127.0.0.1:{port}", model="fixture", timeout=1
            )
            with self.assertRaises(ModelNotSent):
                model(view)

    def test_redirect_and_incomplete_or_parallel_completions_fail_closed(self):
        parallel = choice(tool="first", args={})
        parallel["choices"][0]["message"]["tool_calls"] *= 2
        incomplete = choice("unfinished")
        incomplete["choices"][0]["finish_reason"] = "length"
        for response in (
            (307, {"Location": "/other-provider"}, {}),
            (200, {}, parallel),
            (200, {}, incomplete),
        ):
            with self.subTest(response=response), provider(lambda _: response) as (model, requests):
                with self.assertRaises(ModelResponseError):
                    model({"goal": "test", "observations": []})
                self.assertEqual(len(requests), 1)

    def test_clarification_is_an_opt_in_native_decision(self):
        view = {
            "goal": "Compare the two records",
            "observations": [],
            "input_requests": [
                {"state": "answered", "question": "Which two?", "reply": "A and B"},
                {"state": "withdrawn", "question": "Obsolete question", "reply": None},
            ],
        }

        def ask(_):
            return 200, {}, choice(tool="lunima_ask_user", args={"question": "Which field?"})

        with provider(ask) as (model, calls):
            with self.assertRaisesRegex(ModelResponseError, "unadvertised"):
                model(view)
            self.assertNotIn("tools", calls[0][2])
            self.assertNotIn("A and B", json.dumps(calls[0][2]))
        with provider(ask, allow_clarification=True) as (model, calls):
            self.assertEqual(model(view).value, {"RequestInput": "Which field?"})
            payload = calls[0][2]
            self.assertEqual(payload["tools"][0]["function"]["name"], "lunima_ask_user")
            self.assertEqual(
                payload["messages"][1:],
                [
                    {"role": "assistant", "content": "Which two?"},
                    {"role": "user", "content": "A and B"},
                ],
            )
        for args in ({}, {"question": " "}, {"question": 3}, {"question": "Q", "extra": "x"}):
            with (
                self.subTest(args=args),
                provider(
                    lambda _: (200, {}, choice(tool="lunima_ask_user", args=args)),
                    allow_clarification=True,
                ) as (model, _),
            ):
                with self.assertRaises(ModelResponseError):
                    model(view)

    def test_peer_function_binds_the_exact_granted_pair_and_hides_child_permissions(self):
        first = peer_grant(
            "analyst",
            "review-room",
            label="复核同事",
            grants=[{"tool": "private.lookup", "resource": "child-only-resource"}],
        )
        view = {
            "goal": "Ask 复核同事 for the current status.",
            "observations": [],
            "grants": [first, peer_grant("support", "help-room")],
            "tools": [
                {
                    **first,
                    "description": "A registered name matching the kernel capability.",
                    "input_schema": {"type": "object"},
                    "effect": "unknown",
                    "receipt": "No provider dispatch.",
                }
            ],
        }
        question = {"question": "进展如何？"}
        destination = {"agent": "analyst", "conversation": "review-room"}

        def ask(payload):
            name = next(
                item["function"]["name"]
                for item in payload["tools"]
                if "复核同事" in item["function"]["description"]
            )
            return 200, {}, choice(tool=name, args=question)

        with provider(ask) as (model, calls):
            self.assertEqual(model(view).value, {"Delegate": [{**destination, **question}]})
            payload = calls[0][2]
            first_function, second_function = [tool["function"] for tool in payload["tools"]]
            alias = first_function["name"]
            self.assertNotEqual(alias, second_function["name"])
            self.assertEqual(first_function["parameters"]["required"], ["question"])
            self.assertEqual(
                json.loads(first_function["description"].rsplit("Lunima destination: ", 1)[1]),
                {**destination, "label": "复核同事"},
            )
            self.assertNotIn("private.lookup", json.dumps(payload))
            self.assertNotIn("child-only-resource", json.dumps(payload))

        def replay(_):
            return 200, {}, choice(tool=alias, args=question)

        for scope in (
            {"grants": [], "tools": []},
            {"grants": [peer_grant("support", "help-room")]},
            {"background_check": True},
        ):
            with self.subTest(scope=scope), provider(replay) as (model, calls):
                with self.assertRaisesRegex(ModelResponseError, "unadvertised"):
                    model({**view, **scope})
                self.assertNotIn(
                    alias, [tool["function"]["name"] for tool in calls[0][2].get("tools", [])]
                )

        for change, error in [
            ({"agent": "unknown"}, "requires only"),
            ({"conversation": "help-room"}, "requires only"),
            ({"tenant": "another"}, "requires only"),
            ({"question": " "}, "nonempty"),
            ({"question": "prefix\x00suffix"}, "nonempty"),
            ({"question": "裂" * 11_000}, "32 KiB"),
        ]:

            def malformed(_):
                return 200, {}, choice(tool=alias, args={**question, **change})

            with self.subTest(error=error), provider(malformed) as (model, _):
                with self.assertRaisesRegex(ModelResponseError, error):
                    model(view)

    def test_peer_evidence_carries_actual_completed_reply_and_other_states_without_text(self):
        peer = {"agent": "analyst", "conversation": "review-room", "question": "Current status?"}
        receipts = [
            {**peer, "task": "child-1", "state": "completed", "reply": "3 out of 4 checks passed."},
            {**peer, "task": "child-2", "state": "failed"},
            {**peer, "task": "child-3", "state": "cancelled"},
            {**peer, "task": "child-4", "state": "running"},
        ]
        view = {
            "goal": "Ask the analyst for status.",
            "observations": [],
            "grants": [peer_grant("analyst", "review-room")],
            "delegates": [
                receipts[0],
                {**receipts[1], "reply": "failed draft"},
                {**receipts[2], "reply": "cancelled draft"},
                {**receipts[3], "reply": "partial draft"},
                {**receipts[0], "conversation": "other", "reply": "outside scope"},
            ],
        }
        with provider(lambda _: (200, {}, choice("3 out of 4 checks passed."))) as (model, calls):
            self.assertEqual(model(view).value, {"Complete": "3 out of 4 checks passed."})
            payload = calls[0][2]
            alias = payload["tools"][0]["function"]["name"]
            messages = payload["messages"][1:]
            for assistant, result, receipt in zip(
                messages[::2], messages[1::2], receipts, strict=True
            ):
                self.assertEqual(assistant["role"], "assistant")
                self.assertEqual(result["role"], "tool")
                (call,) = assistant["tool_calls"]
                self.assertEqual(call["id"], result["tool_call_id"])
                self.assertEqual(call["function"]["name"], alias)
                self.assertEqual(
                    json.loads(call["function"]["arguments"]), {"question": peer["question"]}
                )
                self.assertEqual(json.loads(result["content"]), receipt)
