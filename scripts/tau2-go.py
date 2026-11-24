"""Run the public airline benchmark with a desktop Go credential held by this broker."""

import hmac
import http.client
import json
import os
import re
import secrets
import select
import ssl
import subprocess
import sys
import threading
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path
from queue import Empty, Full, LifoQueue
from urllib.parse import urlsplit
from urllib.request import getproxies, proxy_bypass

HOST = "opencode.ai"
MODEL = "deepseek-v4.1-flash"
LIMIT = 2 * 1024 * 1024
TRANSIENT_IO = (OSError, http.client.HTTPException)
PROVIDER_STOPS = {401, 402, 403, 429}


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

    def request(self, path, *, headers, data=None):
        connection = self.checkout()
        try:
            connection.request(
                "GET" if data is None else "POST", path, body=data, headers=headers
            )
            with connection.getresponse() as response:
                body = response.read(LIMIT + 1)
                if len(body) > LIMIT:
                    raise ValueError("response exceeds limit")
                status = response.status
            if connection.sock is not None:
                try:
                    self.idle.put_nowait((time.monotonic(), connection))
                except Full:
                    connection.close()
            return status, body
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
        return self.transport.request(path, headers=headers, data=data)

    def log(self, **fields):
        with (self.directory / "provider.jsonl").open("a", encoding="utf-8") as file:
            file.write(json.dumps({"at": time.time(), **fields}) + "\n")

    def allowance(self, *, force=False):
        with self.lock:
            if self.stop:
                return self.stop
            if (
                not force
                and self.last_check is not None
                and time.monotonic() - self.last_check < 10
            ):
                return None
            for attempt in range(3):
                try:
                    status, raw = self.request("/inference/go/v1/usage")
                except TRANSIENT_IO as error:
                    self.log(failure=type(error).__name__, phase="usage")
                    status, raw = 503, None
                if status < 500:
                    break
                if attempt != 2:
                    time.sleep(0.5 * (attempt + 1))
            if status != 200:
                self.stop = (
                    status if status in PROVIDER_STOPS else 503,
                    "usage_check_failed",
                )
                self.log(usage_http=status)
            else:
                usage = json.loads(raw)["usage"]
                meters = {
                    p: usage[p]["percent"] for p in ("rolling", "weekly", "monthly")
                }
                self.log(usage_percent=meters)
                if any(usage[p]["status"] != "ok" or meters[p] >= 100 for p in meters):
                    self.stop = (429, "subscription_limit")
            self.last_check = time.monotonic()
            return self.stop


class Handler(BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_body(self, status, body):
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def reject(self, status, reason):
        self.send_body(status, json.dumps({"error": {"message": reason}}).encode())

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
                return self.reject(*stop)
            started = time.monotonic()
            status, body = go.request(
                "/inference/go/openai/v1/chat/completions", data=data, session=session
            )
            metadata = json.loads(body) if status == 200 else {}
            with go.lock:
                if status in PROVIDER_STOPS:
                    go.stop = (status, "provider_paused")
                if status == 200:
                    go.transport_failures = 0
                usage = metadata.get("usage") or {}
                go.log(
                    session=session,
                    http=status,
                    elapsed_ms=round((time.monotonic() - started) * 1000),
                    usage=usage,
                    allowance=(usage.get("opencode") or {}).get("allowance"),
                )
        except (OSError, http.client.HTTPException, KeyError, ValueError) as error:
            with go.lock:
                go.transport_failures += 1
                if go.stop is None and go.transport_failures >= 3:
                    go.stop = (503, "provider_transport_or_usage_unavailable")
                outcome = go.stop or (502, "individual_request_failed")
                go.log(
                    session=session,
                    failure=type(error).__name__,
                    cause=type(getattr(error, "reason", None)).__name__,
                )
            return self.reject(*outcome)
        self.send_body(status, body)


class BrokerServer(ThreadingHTTPServer):
    def handle_error(self, request, client_address):
        if not isinstance(sys.exception(), (BrokenPipeError, ConnectionResetError)):
            super().handle_error(request, client_address)


def main():
    directory = Path(sys.argv[1]).resolve()
    directory.mkdir(parents=True, exist_ok=True)
    go = Go(json.load(sys.stdin), directory)
    stop = go.allowance()
    if stop:
        print("Preflight paused:", stop, flush=True)
        go.transport.close()
        return 1
    if os.environ.get("LUNIMA_TAU2_USAGE_ONLY") == "1":
        print("Usage preflight passed. No model requests made.", flush=True)
        go.transport.close()
        return 0
    concurrency = os.environ.get("LUNIMA_TAU2_CONCURRENCY", "4")
    if concurrency not in {"1", "2", "3", "4"}:
        raise ValueError("Expected LUNIMA_TAU2_CONCURRENCY to be between 1 and 4")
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
                    *(
                        ["--resume-broker"]
                        if os.environ.get("LUNIMA_TAU2_RESUME_BROKER") == "1"
                        else []
                    ),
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
