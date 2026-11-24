"""Use a loopback broker and fake upstream transport for provider pressure."""

import http.client
import json
import os
import sqlite3
import threading
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
from io import StringIO
from pathlib import Path
from runpy import run_path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
from unittest.mock import Mock, patch

from tau2_lunima.ledger import Ledger, stop_run
from tau2_lunima.report import provider_report

BROKER_PATH = Path(__file__).resolve().parents[4] / "scripts" / "tau2-go.py"


class BrokerTest(unittest.TestCase):
    def test_explicit_canary_and_resume_verify_allowance_before_launch(self):
        main = run_path(str(BROKER_PATH))["main"]
        with TemporaryDirectory() as temporary:
            path = Path(temporary) / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as database:
                ledger = Ledger(database, {"test": True})
                stop_run(path, {"status": 429, "reason": "rate_limit"})
                usage = {
                    p: {"percent": 1, "status": "ok"} for p in ("rolling", "weekly", "monthly")
                }
                transport = Mock()
                transport.request.return_value = (200, json.dumps({"usage": usage}).encode(), {})
                launch = Mock(return_value=SimpleNamespace(returncode=0))
                for probe in (True, False):
                    if not probe:
                        self.assertTrue(ledger.claim_canary("lunima", "0", 0, 123, 100))
                        ledger.finish("lunima", "0", 0, "scored", {})
                    mode = "LUNIMA_TAU2_PROBE_429" if probe else "LUNIMA_TAU2_RESUME_AFTER_CANARY"
                    with (
                        patch.dict(
                            main.__globals__,
                            {
                                "Transport": Mock(return_value=transport),
                                "subprocess": SimpleNamespace(run=launch),
                            },
                        ),
                        patch.dict(
                            os.environ, {mode: "1", "LUNIMA_TAU2_CONCURRENCY": "4"}, clear=True
                        ),
                        patch("sys.argv", [str(BROKER_PATH), temporary]),
                        patch("sys.stdin", StringIO('"synthetic-key"')),
                    ):
                        self.assertEqual(main(), 0)
                    argv = launch.call_args.args[0]
                    self.assertEqual(argv[argv.index("--concurrency") + 1], "1" if probe else "4")
                    self.assertIn(
                        "--probe-unknown-429" if probe else "--resume-after-429-canary", argv
                    )
                    self.assertIn("LUNIMA_TAU2_PROBE_PREFLIGHT_AT", launch.call_args.kwargs["env"])
                self.assertEqual(
                    [call.args[0] for call in transport.request.call_args_list],
                    ["/inference/go/v1/usage", "/inference/go/v1/usage"],
                )

    def test_pause_blocks_new_http_and_preserves_late_success_billing(self):
        broker = run_path(str(BROKER_PATH))
        entered = threading.Event()
        release = threading.Event()
        requests = []
        before_slot = "tau2-fixture-upstream-0-0-agent"
        limited_slot = "tau2-fixture-lunima-0-0-agent"
        usage = {
            window: {
                "percent": 1 if window == "rolling" else 0,
                "status": "ok",
                "resetsAt": "2026-11-25T04:00:00.000Z",
            }
            for window in ("rolling", "weekly", "monthly")
        }

        def upstream(path, *, headers, data, admit):
            if data is None:
                return 200, json.dumps({"usage": usage}).encode(), {}
            admit()
            session = headers["x-opencode-session"]
            requests.append(session)
            if session == before_slot:
                entered.set()
                if not release.wait(5):
                    raise TimeoutError("Fixture did not release the request")
                return (
                    200,
                    b'{"usage":{"cost":0.001,"opencode":{"allowance":0.002,"billing_source":"go"}}}',
                    {},
                )
            return (
                429,
                b'{"error":{"code":"rate_limit_exceeded","message":"private fixture data"}}',
                {"Retry-After": "5"},
            )

        with TemporaryDirectory() as temporary:
            directory = Path(temporary)
            with closing(sqlite3.connect(directory / "ledger.sqlite")) as database:
                ledger = Ledger(database, {"test": True})
                transport = Mock()
                transport.request.side_effect = upstream
                go_class = broker["Go"]
                with patch.dict(
                    go_class.__init__.__globals__, {"Transport": Mock(return_value=transport)}
                ):
                    go = go_class("synthetic-key", directory)
                with broker["BrokerServer"](("127.0.0.1", 0), broker["Handler"]) as server:
                    server.go = go
                    thread = threading.Thread(target=server.serve_forever)
                    thread.start()

                    def post(session):
                        with closing(
                            http.client.HTTPConnection("127.0.0.1", server.server_port, timeout=5)
                        ) as client:
                            client.request(
                                "POST",
                                "/v1/chat/completions",
                                '{"model":"deepseek-v4.1-flash"}',
                                {
                                    "Authorization": "Bearer " + go.token,
                                    "x-opencode-session": session,
                                },
                            )
                            with client.getresponse() as response:
                                return (
                                    response.status,
                                    response.getheader("X-Lunima-Eval-Stop-Recorded"),
                                    response.read(),
                                )

                    try:
                        with ThreadPoolExecutor(max_workers=1) as executor:
                            inflight = executor.submit(post, before_slot)
                            try:
                                self.assertTrue(entered.wait(5))
                                status, marker, body = post(limited_slot)
                                self.assertEqual((status, marker), (429, "1"))
                                self.assertNotIn(b"private fixture data", body)
                                stop = ledger.stop_reason()
                                self.assertEqual(stop["reason"], "short_rate_limit")
                                self.assertEqual(stop["retry_after_seconds"], 5)
                                self.assertEqual(
                                    post("tau2-fixture-lunima-1-0-user")[:2], (429, "1")
                                )
                                self.assertFalse(ledger.claim("lunima", "1", 0, 123))
                                self.assertEqual(requests, [before_slot, limited_slot])
                            finally:
                                release.set()
                            self.assertEqual(inflight.result()[0], 200)
                    finally:
                        server.shutdown()
                        thread.join()
            report = provider_report(directory / "provider.jsonl")
            self.assertEqual(report["stops"], [stop])
            self.assertEqual(
                report["last_usage_resets_at"]["rolling"], "2026-11-25T04:00:00.000000+00:00"
            )
            self.assertEqual(report["last_usage_exhausted_windows"], [])
            late = report["arm_role_requests"]["upstream_agent"]
            self.assertEqual(late["request_status"], {"200": 1})
            self.assertEqual(late["cost"]["charged_usd"], {"request_count": 1, "total": 0.001})
            self.assertEqual(late["cost"]["go_allowance_usd"], {"request_count": 1, "total": 0.002})

    def test_quota_preflight_keeps_only_validated_evidence(self):
        broker = run_path(str(BROKER_PATH))
        for weekly_reset in ("2026-11-25T18:00:00-05:00", "private fixture data"):
            with self.subTest(weekly_reset=weekly_reset), TemporaryDirectory() as temporary:
                directory = Path(temporary)
                usage = {
                    "rolling": {
                        "percent": 100,
                        "status": "limited",
                        "resetsAt": "2026-11-25T05:00:00Z",
                    },
                    "weekly": {"percent": 100, "status": "limited", "resetsAt": weekly_reset},
                    "monthly": {"percent": 45, "status": "ok", "resetsAt": "2026-11-26T23:00:00Z"},
                }
                transport = Mock()
                transport.request.return_value = (200, json.dumps({"usage": usage}).encode(), {})
                with patch.dict(
                    broker["Go"].__init__.__globals__, {"Transport": Mock(return_value=transport)}
                ):
                    go = broker["Go"]("synthetic-key", directory)
                with closing(sqlite3.connect(directory / "ledger.sqlite")) as database:
                    ledger = Ledger(database, {"test": True})
                    stop = go.allowance()
                    self.assertEqual(ledger.stop_reason(), stop)
                    self.assertEqual(stop["reason"], "quota")
                    self.assertEqual(stop["exhausted_windows"], ["rolling", "weekly"])
                    self.assertIsNone(ledger.next_cooldown())
                    self.assertEqual(
                        stop["quota_reset_not_before"],
                        "2026-11-25T23:00:00.000000+00:00"
                        if weekly_reset.endswith("-05:00")
                        else None,
                    )
                requests = transport.request.call_args_list
                self.assertEqual([call.args[0] for call in requests], ["/inference/go/v1/usage"])
                evidence = (directory / "provider.jsonl").read_text(encoding="utf8")
                self.assertNotIn("private fixture data", evidence)

    def test_old_429_pause_does_not_even_construct_the_transport_for_preflight(self):
        main = run_path(str(BROKER_PATH))["main"]
        with TemporaryDirectory() as temporary:
            path = Path(temporary) / "ledger.sqlite"
            with closing(sqlite3.connect(path)) as database:
                ledger = Ledger(database, {"test": True})
                old_stop = {"status": 429, "reason": "rate_limit"}
                stop_run(path, old_stop)
                go = Mock(side_effect=AssertionError("No provider access is allowed"))
                with (
                    patch.dict(main.__globals__, {"Go": go}),
                    patch("sys.argv", [str(BROKER_PATH), temporary]),
                    patch.dict(
                        os.environ,
                        {"LUNIMA_TAU2_USAGE_ONLY": "1"},
                    ),
                ):
                    self.assertEqual(main(), 1)
                go.assert_not_called()
                self.assertEqual(ledger.stop_reason(), old_stop)
                self.assertFalse(path.with_name("provider.jsonl").exists())
