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


class ChatCompletionsContract(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        directory = tempfile.TemporaryDirectory()
        self.addCleanup(directory.cleanup)
        url = os.environ.get("LUNIMA_TEST_DATABASE_URL")
        self.store = {"postgres": url} if url else {"sqlite": Path(directory.name) / "runtime.db"}
        self.ctx = Context("fixture", str(uuid4()), "room", "agent")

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
