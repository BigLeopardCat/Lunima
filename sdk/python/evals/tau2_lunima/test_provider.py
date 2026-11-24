"""Exercise the provider accounting with the pinned LiteLLM response types."""

from __future__ import annotations

import os
import sqlite3
import unittest
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from threading import Event
from types import SimpleNamespace
from unittest.mock import Mock, patch

from litellm import ModelResponse
from tau2.utils import llm_utils

from tau2_lunima.ledger import Ledger
from tau2_lunima.provider import ProviderStopped, Usage, current_usage, install_transport


class ProviderTest(unittest.TestCase):
    def test_cached_token_details_from_chat_completion(self):
        response = ModelResponse(
            model="deepseek-v4.1-flash",
            choices=[
                {
                    "index": 0,
                    "message": {"role": "assistant", "content": "Hi"},
                    "finish_reason": "stop",
                }
            ],
            usage={
                "prompt_tokens": 147,
                "completion_tokens": 16,
                "total_tokens": 163,
                "prompt_tokens_details": {"cached_tokens": 129},
            },
        )
        usage = Usage()
        usage.record("agent", response)
        self.assertEqual(
            usage.tokens,
            {"agent_input": 147, "agent_output": 16, "agent_cached_input": 129},
        )
        self.assertEqual(usage.status, {"200": 1})

    def test_unexpected_usage_failure_stops_new_requests(self):
        model = "openai/test-model"
        response = SimpleNamespace(usage=SimpleNamespace(prompt_tokens=1, completion_tokens=3))
        provider = Mock(return_value=response)
        environment = {
            "OPENAI_API_BASE": "http://127.0.0.1:3210/v1",
            "OPENAI_API_KEY": "local-fixture-only",
        }
        with (
            TemporaryDirectory() as temporary,
            patch.dict(os.environ, environment),
            patch.object(llm_utils, "completion", provider),
        ):
            path = Path(temporary) / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as connection:
                ledger = Ledger(connection, {"test": True})
                stopped = Event()
                install_transport(stopped, path, smoke=False, model=model)
                token = current_usage.set(Usage())
                try:
                    with self.assertRaises(ProviderStopped):
                        llm_utils.completion(
                            model=model, extra_headers={"X-Lunima-Eval-Role": "user"}
                        )
                    self.assertTrue(stopped.is_set())
                    self.assertEqual(
                        ledger.stop_reason(),
                        {"reason": "provider_instrumentation", "error_type": "AttributeError"},
                    )
                    self.assertFalse(ledger.claim("lunima", "0", 0, 1))
                    with self.assertRaises(ProviderStopped):
                        llm_utils.completion(
                            model=model, extra_headers={"X-Lunima-Eval-Role": "user"}
                        )
                    provider.assert_called_once()
                finally:
                    current_usage.reset(token)
