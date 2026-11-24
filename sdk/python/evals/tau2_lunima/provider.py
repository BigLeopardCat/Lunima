"""Observe the shared upstream model transport and stop on quota responses."""

from __future__ import annotations

import os
from collections import Counter
from contextvars import ContextVar
from dataclasses import dataclass, field
from pathlib import Path
from threading import Event
from urllib.parse import urlsplit

from tau2.utils import llm_utils

from tau2_lunima.ledger import stop_run

STOP_STATUSES = {
    401: "authentication",
    402: "quota",
    403: "authorization",
    429: "rate_limit",
    503: "broker_unavailable",
}


class ProviderStopped(Exception):
    """The shared provider stopped accepting this run's requests."""


@dataclass
class Usage:
    requests: Counter = field(default_factory=Counter)
    status: Counter = field(default_factory=Counter)
    tokens: Counter = field(default_factory=Counter)

    def record(self, role: str, response) -> None:
        self.status["200"] += 1
        if (usage := response.usage) is None:
            return
        self.tokens[f"{role}_input"] += usage.prompt_tokens or 0
        self.tokens[f"{role}_output"] += usage.completion_tokens or 0
        details = usage.prompt_tokens_details
        if details is not None:
            self.tokens[f"{role}_cached_input"] += details.cached_tokens or 0


current_usage: ContextVar[Usage] = ContextVar("tau2_provider_usage")


def install_transport(stopped: Event, ledger: Path, *, smoke: bool, model: str) -> None:
    actual_completion = llm_utils.completion
    if smoke:
        llm_utils.completion = smoke_completion
        return

    base_url = os.environ.get("OPENAI_API_BASE", "")
    endpoint = urlsplit(base_url)
    if (
        endpoint.scheme != "http"
        or endpoint.hostname not in {"127.0.0.1", "::1"}
        or not endpoint.port
        or endpoint.username is not None
        or endpoint.path.rstrip("/") != "/v1"
        or endpoint.query
        or endpoint.fragment
        or not os.environ.get("OPENAI_API_KEY")
    ):
        raise ValueError("Set OPENAI_API_BASE and OPENAI_API_KEY for the local model broker")

    def observed_completion(**kwargs):
        if kwargs["model"] != model:
            raise ValueError("The requested model differs from the matched evaluation model")
        if stopped.is_set():
            raise ProviderStopped("The shared provider stopped the run")
        usage = current_usage.get()
        role = kwargs["extra_headers"]["X-Lunima-Eval-Role"]
        usage.requests[role] += 1
        try:
            response = actual_completion(
                **kwargs, api_base=base_url, api_key=os.environ["OPENAI_API_KEY"]
            )
        except Exception as error:
            status = getattr(error, "status_code", None)
            usage.status[str(status or "transport_error")] += 1
            if status in STOP_STATUSES:
                stopped.set()
                stop_run(ledger, {"status": status, "reason": STOP_STATUSES[status]})
            raise
        try:
            usage.record(role, response)
        except Exception as error:
            stopped.set()
            stop_run(
                ledger,
                {"reason": "provider_instrumentation", "error_type": type(error).__name__},
            )
            raise ProviderStopped(
                f"Could not record provider usage: {type(error).__name__}"
            ) from error
        return response

    llm_utils.completion = observed_completion


def smoke_completion(*, messages: list[dict], tools: list[dict] | None, **kwargs):
    """Exercise the native tool path with a scripted, unscored conversation."""
    from litellm import ModelResponse

    role = kwargs["extra_headers"]["X-Lunima-Eval-Role"]
    tool_call = None
    if role == "user":
        content = (
            "###STOP###"
            if any(message["role"] == "assistant" for message in messages)
            else "Please look up a reservation."
        )
    elif messages[-1]["role"] == "tool":
        content = "I could not find that reservation."
    else:
        assert tools and "get_reservation_details" in {t["function"]["name"] for t in tools}
        content = None
        tool_call = {
            "id": "smoke-reservation-read",
            "type": "function",
            "function": {
                "name": "get_reservation_details",
                "arguments": '{"reservation_id":"LUNIMA-SMOKE"}',
            },
        }
    # The simulator's model receives the opening greeting as a user message.
    return ModelResponse(
        model=kwargs["model"],
        choices=[
            {
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": content,
                    "tool_calls": [tool_call] if tool_call else None,
                },
                "finish_reason": "tool_calls" if tool_call else "stop",
            }
        ],
        usage={"prompt_tokens": 0, "completion_tokens": 0, "total_tokens": 0},
    )
