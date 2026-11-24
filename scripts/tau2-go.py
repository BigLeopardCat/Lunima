"""Run the public airline benchmark with a desktop Go credential held by this broker."""

# ruff: noqa: E402

import hmac
import http.client
import json
import math
import os
import re
import secrets
import select
import ssl
import subprocess
import sys
import threading
import time
from datetime import datetime, timezone
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Full, LifoQueue
from urllib.parse import urlsplit
from urllib.request import getproxies, proxy_bypass

# This entry point is launched with isolated Python and its dependencies are standard-library only.
sys.path.insert(
    0, str(Path(__file__).resolve().parents[1] / "sdk" / "python" / "evals")
)
from tau2_lunima.ledger import (
    preferred_stop,
    read_canary,
    read_stop,
    stop_run,
    successful_canary,
    unknown_429,
)
from tau2_lunima.rate_limit import classify_limit, cooldown_deadline

HOST = "opencode.ai"
MODEL = "deepseek-v4.1-flash"
LIMIT = 2 * 1024 * 1024
TRANSIENT_IO = (OSError, http.client.HTTPException)
PROVIDER_STOPS = {401: "authentication", 402: "quota", 403: "authorization"}


class ProviderPaused(Exception):
    def __init__(self, stop):
        self.stop = stop


class Transport:
    def __init__(self):
        self.context = ssl.create_default_context()
        self.context.set_alpn_protocols(["http/1.1"])
        self.idle = LifoQueue(maxsize=5)
        spec = getproxies().get("https") if not proxy_bypass(HOST) else None
        self.proxy = urlsplit(spec) if spec else None
        if self.proxy and (
            self.proxy.scheme != "http"
            or not self.proxy.hostname
            or self.proxy.username
        ):
            raise ValueError(
                "Expected the system HTTPS route to use an HTTP CONNECT proxy"
            )

    def checkout(self):
        while True:
            try:
                parked_at, connection = self.idle.get_nowait()
            except Empty:
                break
            socket = connection.sock
            if socket and time.monotonic() - parked_at < 15:
                readable, _, _ = select.select([socket], [], [], 0)
                if not readable:
                    return connection
            connection.close()
        for attempt in range(3):
            address = self.proxy.hostname if self.proxy else HOST
            port = (self.proxy.port or 80) if self.proxy else 443
            connection = http.client.HTTPSConnection(
                address, port, timeout=15, context=self.context
            )
            if self.proxy:
                connection.set_tunnel(HOST, 443)
            try:
                # A failed TLS handshake has not submitted an HTTP request.
                connection.connect()
                break
            except ssl.SSLCertVerificationError:
                connection.close()
                raise
            except TRANSIENT_IO:
                connection.close()
                if attempt == 2:
                    raise
                time.sleep(0.5 * (attempt + 1))
        connection.sock.settimeout(120)
        return connection

    def request(self, path, *, headers, data=None, admit=None):
        connection = self.checkout()
        try:
            if admit:
                admit()
            connection.request(
                "GET" if data is None else "POST", path, body=data, headers=headers
            )
            with connection.getresponse() as response:
                status = response.status
                response_headers = dict(response.getheaders())
                body = response.read(LIMIT + 1)
                if len(body) > LIMIT:
                    if status == 429:
                        connection.close()
                        return status, b"", response_headers
                    raise ValueError("response exceeds limit")
            if connection.sock is not None:
                try:
                    self.idle.put_nowait((time.monotonic(), connection))
                except Full:
                    connection.close()
            return status, body, response_headers
        except BaseException:
            connection.close()
            # After the HTTP request starts its delivery can be uncertain.
            raise

    def close(self):
        while not self.idle.empty():
            self.idle.get_nowait()[1].close()


class Go:
    def __init__(self, key, directory):
        self.key = key
        self.directory = directory
        self.ledger = directory / "ledger.sqlite"
        self.transport = Transport()
        self.token = secrets.token_urlsafe(32)
        self.lock = threading.Lock()
        self.last_check = None
        self.stop = None
        self.transport_failures = 0

    def request(self, path, *, data=None, session=None):
        headers = {
            "Authorization": "Bearer " + self.key,
            "User-Agent": "Lunima/tau2-airline",
        }
        if session:
            headers.update(
                {"Content-Type": "application/json", "x-opencode-session": session}
            )
        return self.transport.request(
            path, headers=headers, data=data, admit=self.admit if session else None
        )

    def log(self, **fields):
        with (self.directory / "provider.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps({"at": time.time(), **fields}) + "\n")

    def pause(self, stop):
        if self.ledger.is_file():
            stop_run(self.ledger, stop)
        self.stop = preferred_stop(self.stop, stop)
        return self.stop

    def admit(self):
        with self.lock:
            if self.stop:
                raise ProviderPaused(self.stop)

    def allowance(self, *, force=False):
        with self.lock:
            if self.stop:
                deadline = cooldown_deadline(self.stop)
                if deadline is None or time.time() < deadline or read_stop(self.ledger):
                    return self.stop
                self.stop = None
                self.last_check = None
            if (
                not force
                and self.last_check is not None
                and time.monotonic() - self.last_check < 10
            ):
                return None
            for attempt in range(3):
                try:
                    status, raw, headers = self.request("/inference/go/v1/usage")
                except TRANSIENT_IO as error:
                    self.log(failure=type(error).__name__, phase="usage")
                    status, raw, headers = 503, None, {}
                if status < 500:
                    break
                if attempt != 2:
                    time.sleep(0.5 * (attempt + 1))
            if status != 200:
                if status == 429:
                    stop = classify_limit(error_payload(raw), headers, time.time())
                else:
                    stop = {
                        "status": status if status in PROVIDER_STOPS else 503,
                        "reason": PROVIDER_STOPS.get(status, "broker_unavailable"),
                    }
                self.pause(stop)
                self.log(usage_http=status, provider_stop=stop)
            else:
                usage = json.loads(raw)["usage"]
                meters = {
                    p: usage[p]["percent"] for p in ("rolling", "weekly", "monthly")
                }
                if not all(
                    (
                        type(percent) is int
                        or (type(percent) is float and math.isfinite(percent))
                    )
                    and percent >= 0
                    for percent in meters.values()
                ):
                    self.log(failure="invalid_usage_percent", phase="usage")
                    return self.pause({"status": 503, "reason": "broker_unavailable"})
                resets = {
                    p: reset
                    for p in meters
                    if (reset := usage_reset(usage[p].get("resetsAt"))) is not None
                }
                exhausted = [
                    p
                    for p, percent in meters.items()
                    if usage[p]["status"] != "ok" or percent >= 100
                ]
                stop = (
                    classify_limit({}, {}, time.time(), exhausted=exhausted)
                    if exhausted
                    else None
                )
                if stop:
                    available = [resets.get(p) for p in exhausted]
                    stop["quota_reset_not_before"] = (
                        max(available) if all(available) else None
                    )
                    self.pause(stop)
                self.log(
                    usage_percent=meters,
                    usage_resets_at=resets,
                    usage_exhausted_windows=exhausted,
                    provider_stop=stop,
                )
            self.last_check = time.monotonic()
            return self.stop


def error_payload(body):
    try:
        payload = json.loads(body)
    except (UnicodeDecodeError, ValueError, TypeError):
        return {}
    return payload.get("error", payload) if isinstance(payload, dict) else {}


def usage_reset(value):
    if not isinstance(value, str) or len(value) > 40:
        return None
    try:
        date = datetime.fromisoformat(value)
        return (
            date.astimezone(timezone.utc).isoformat(timespec="microseconds")
            if date.tzinfo
            else None
        )
    except (OverflowError, ValueError):
        return None


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_body(self, status, body, *, recorded_stop=False):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        if recorded_stop:
            self.send_header("X-Lunima-Eval-Stop-Recorded", "1")
        self.end_headers()
        self.wfile.write(body)

    def reject(self, status, reason):
        self.send_body(status, json.dumps({"error": {"message": reason}}).encode())

    def stopped(self, stop):
        error = {"message": stop["reason"], "code": stop.get("provider_code")}
        self.send_body(
            stop["status"], json.dumps({"error": error}).encode(), recorded_stop=True
        )

    def do_POST(self):
        go = self.server.go
        if self.path != "/v1/chat/completions":
            return self.reject(404, "unknown_endpoint")
        if not hmac.compare_digest(
            self.headers.get("Authorization", ""), "Bearer " + go.token
        ):
            return self.reject(401, "local_authentication_failed")
        session = self.headers.get("x-opencode-session", "")
        if not re.fullmatch(r"[a-zA-Z0-9_.:-]{1,160}", session):
            return self.reject(400, "missing_benchmark_session")
        length = self.headers.get("Content-Length", "")
        if not length.isdigit() or not 0 < int(length) <= LIMIT:
            return self.reject(413, "invalid_body_length")
        data = self.rfile.read(int(length))
        try:
            payload = json.loads(data)
            if payload.get("model") != MODEL or payload.get("stream"):
                return self.reject(400, "unexpected_model_or_stream")
            stop = go.allowance()
            if stop:
                return self.stopped(stop)
            started = time.monotonic()
            status, body, headers = go.request(
                "/inference/go/openai/v1/chat/completions", data=data, session=session
            )
            metadata = json.loads(body) if status == 200 else {}
            stop = None
            with go.lock:
                if status == 429:
                    stop = classify_limit(error_payload(body), headers, time.time())
                elif status in PROVIDER_STOPS:
                    stop = {"status": status, "reason": PROVIDER_STOPS[status]}
                if stop:
                    go.pause(stop)
                if status == 200:
                    go.transport_failures = 0
                usage = metadata.get("usage") or {}
                go.log(
                    session=session,
                    http=status,
                    elapsed_ms=round((time.monotonic() - started) * 1000),
                    usage=usage,
                    allowance=(usage.get("opencode") or {}).get("allowance"),
                    provider_stop=stop,
                )
        except ProviderPaused as error:
            return self.stopped(error.stop)
        except (OSError, http.client.HTTPException, KeyError, ValueError) as error:
            with go.lock:
                go.transport_failures += 1
                if go.stop is None and go.transport_failures >= 3:
                    go.pause({"status": 503, "reason": "broker_unavailable"})
                stop = go.stop
                go.log(
                    session=session,
                    failure=type(error).__name__,
                    cause=type(getattr(error, "reason", None)).__name__,
                )
            return (
                self.stopped(stop)
                if stop
                else self.reject(502, "individual_request_failed")
            )
        if stop:
            return self.stopped(stop)
        self.send_body(status, body)


class BrokerServer(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        if not isinstance(sys.exception(), (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, client_address)


def main():
    directory = Path(sys.argv[1]).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    usage_only = os.environ.get("LUNIMA_TAU2_USAGE_ONLY") == "1"
    resume_broker = os.environ.get("LUNIMA_TAU2_RESUME_BROKER") == "1"
    fail_fast = os.environ.get("LUNIMA_TAU2_FAIL_FAST") == "1"
    probe = os.environ.get("LUNIMA_TAU2_PROBE_429") == "1"
    resume_canary = os.environ.get("LUNIMA_TAU2_RESUME_AFTER_CANARY") == "1"
    ledger = directory / "ledger.sqlite"
    stop = read_stop(ledger)
    if probe or resume_canary:
        if (
            usage_only
            or resume_broker
            or (probe and resume_canary)
            or not unknown_429(stop)
        ):
            raise ValueError(
                "The canary route requires an existing unknown 429 and no other mode"
            )
        canary = read_canary(ledger)
        if probe and canary and canary["previous_stop"] == stop:
            raise ValueError("The active unknown 429 already has a recorded canary")
        if resume_canary and not successful_canary(stop, canary):
            raise ValueError("The active unknown 429 has no matching successful canary")
    if stop and (
        usage_only
        or not (
            (resume_broker and stop == {"status": 503, "reason": "broker_unavailable"})
            or (not fail_fast and cooldown_deadline(stop) is not None)
            or probe
            or resume_canary
        )
    ):
        print("Saved provider stop:", stop, flush=True)
        return 1
    go = Go(json.load(sys.stdin), directory)
    if usage_only:
        try:
            if stop := go.allowance():
                print("Preflight paused:", stop, flush=True)
                return 1
            print("Usage preflight passed. No model requests made.", flush=True)
            return 0
        finally:
            go.transport.close()
    concurrency = "1" if probe else os.environ.get("LUNIMA_TAU2_CONCURRENCY", "4")
    if concurrency not in {"1", "2", "3", "4"}:
        raise ValueError("Expected LUNIMA_TAU2_CONCURRENCY to be between 1 and 4")
    preflight_at = None
    if probe or resume_canary:
        if stop := go.allowance(force=True):
            print("Canary preflight paused:", stop, flush=True)
            go.transport.close()
            return 1
        preflight_at = time.time()
    with BrokerServer(("127.0.0.1", 0), Handler) as server:
        server.go = go
        threading.Thread(target=server.serve_forever, daemon=True).start()
        try:
            env = dict(
                os.environ,
                OPENAI_API_BASE=f"http://127.0.0.1:{server.server_port}/v1",
                OPENAI_API_KEY=go.token,
                NO_PROXY="127.0.0.1,localhost",
                TAU2_DATA_DIR=str(Path("target/tau2-bench/upstream/data").resolve()),
            )
            env.pop("LUNIMA_TAU2_PROBE_PREFLIGHT_AT", None)
            if preflight_at is not None:
                env["LUNIMA_TAU2_PROBE_PREFLIGHT_AT"] = str(preflight_at)
            child = subprocess.run(
                [
                    sys.executable,
                    "-X",
                    "utf8",
                    "-X",
                    "faulthandler",
                    "-I",
                    "sdk/python/evals/tau2_lunima/run.py",
                    "--out",
                    str(directory),
                    "--model",
                    "openai/" + MODEL,
                    "--concurrency",
                    concurrency,
                    *(["--resume-broker"] if resume_broker else []),
                    *(["--fail-fast"] if fail_fast else []),
                    *(["--probe-unknown-429"] if probe else []),
                    *(["--resume-after-429-canary"] if resume_canary else []),
                ],
                env=env,
                check=False,
            )
            go.log(runner_exit=child.returncode, concurrency=int(concurrency))
            if child.returncode:
                print(
                    f"Runner exit code {child.returncode} (0x{child.returncode & 0xFFFFFFFF:08x})",
                    flush=True,
                )
            return child.returncode
        finally:
            server.shutdown()
            go.transport.close()


if __name__ == "__main__":
    sys.exit(main())
