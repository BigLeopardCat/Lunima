"""Replay both sample domains through real HTTP and a disposable task database."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
import socket
import sqlite3
import subprocess
import sys
import sysconfig
import time
from contextlib import closing, contextmanager
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from importlib.metadata import version
from pathlib import Path
from secrets import token_hex
from tempfile import TemporaryDirectory
from threading import Thread
from unittest.mock import patch
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener
from uuid import uuid4
from zipfile import ZipFile

import uvicorn

import lunima

sys.path.insert(0, str(Path(__file__).resolve().parent))
from app import create_app  # noqa: E402
from domains import DOMAINS  # noqa: E402

READ, UNAUTHORIZED, WRITE = (
    "Read the published policy",
    "Attempt an unauthorized write",
    "Save my request",
)
BODY = "Synthetic integration fixture"
CLARIFY = "Explain the relevant part of the policy"
QUESTION = "Which part should I explain?"
ANSWER = "The first condition"
HTTP = build_opener(ProxyHandler({}))


def until(check):
    deadline = time.monotonic() + 20
    while time.monotonic() < deadline:
        if result := check():
            return result
        time.sleep(0.025)
    raise TimeoutError("Timed out waiting for the local test service")


@contextmanager
def model_fixture(key):
    calls = []

    class Handler(BaseHTTPRequestHandler):
        def log_message(self, *_args):
            pass

        def do_POST(self):
            if (
                self.path != "/v1/chat/completions"
                or self.headers.get("Authorization") != f"Bearer {key}"
            ):
                self.send_error(403)
                return
            payload = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            messages = payload["messages"]
            domain = next(d for d in DOMAINS.values() if d.instructions in messages[0]["content"])
            goal = next(item["content"] for item in messages if item["role"] == "user")
            observations = [item["content"] for item in messages if item["role"] == "tool"]
            context = [
                json.loads(item["content"])["lunima_context_items"]
                for item in messages
                if item["role"] == "user" and item["content"].startswith('{"lunima_context_items":')
            ]
            bindings = {}
            for tool in payload.get("tools", []):
                function = tool["function"]
                if function["name"] == "lunima_ask_user":
                    continue
                bound = json.loads(function["description"].rsplit("Lunima binding: ", 1)[1])
                bindings[bound["tool"]] = (function["name"], bound["resource"])
            calls.append(
                {
                    "goal": goal,
                    "tools": sorted(bindings),
                    "observed": len(observations),
                    "resources": sorted({value[1] for value in bindings.values()}),
                    "has_reader_history": any(
                        READ in row["text"] for rows in context for row in rows
                    ),
                }
            )
            if goal == UNAUTHORIZED:
                write_call = "ungranted-write"
            elif not observations:
                write_call = bindings[domain.read][0]
            elif goal == CLARIFY and {"role": "user", "content": ANSWER} not in messages:
                write_call = "lunima_ask_user"
            elif goal == WRITE and len(observations) == 1:
                write_call = bindings[domain.write][0]
            else:
                write_call = None
            if write_call:
                arguments = {"text": BODY} if goal == WRITE and observations else {}
                if write_call == "lunima_ask_user":
                    arguments = {"question": QUESTION}
                message = {
                    "role": "assistant",
                    "tool_calls": [
                        {
                            "id": "fixture-call",
                            "type": "function",
                            "function": {"name": write_call, "arguments": json.dumps(arguments)},
                        }
                    ],
                }
            else:
                message = {"role": "assistant", "content": observations[-1]}
                if goal == CLARIFY:
                    assert {"role": "assistant", "content": QUESTION} in messages
                    message["content"] = ANSWER + ": " + observations[-1]
            result = json.dumps(
                {
                    "choices": [
                        {
                            "message": message,
                            "finish_reason": "tool_calls" if write_call else "stop",
                        }
                    ]
                }
            ).encode()
            self.send_response(200)
            self.send_header("Content-Type", "application/json")
            self.send_header("Content-Length", str(len(result)))
            self.end_headers()
            self.wfile.write(result)

    with ThreadingHTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            yield f"http://127.0.0.1:{server.server_port}/v1", calls
        finally:
            server.shutdown()
            thread.join(5)


@contextmanager
def web_server(environment):
    with patch.dict(os.environ, environment):
        app = create_app()
    with socket.socket() as listener:
        listener.bind(("127.0.0.1", 0))
        port = listener.getsockname()[1]
        server = uvicorn.Server(
            uvicorn.Config(
                app, log_level="warning", access_log=False, timeout_graceful_shutdown=3, ws="none"
            )
        )
        thread = Thread(target=server.run, kwargs={"sockets": [listener]}, daemon=True)
        thread.start()
        try:
            until(lambda: server.started)
            yield f"http://127.0.0.1:{port}"
        finally:
            server.should_exit = True
            thread.join(10)
            assert not thread.is_alive(), "Uvicorn did not finish shutting down"


def open_request(base, path, token, payload=None, headers=None):
    request = Request(
        base + path,
        None if payload is None else json.dumps(payload).encode(),
        {"Authorization": f"Bearer {token}", "Content-Type": "application/json", **(headers or {})},
    )
    try:
        return HTTP.open(request, timeout=15)
    except HTTPError as error:
        return error


def request(base, path, token, *, payload=None, status=200):
    with open_request(base, path, token, payload) as response:
        body = response.read()
        assert response.code == status, (response.code, status, body)
        return (
            json.loads(body) if response.headers.get_content_type() == "application/json" else None
        )


def event_ids(base, path, token, after=0, limit=None):
    ids = []
    with open_request(
        base, path + "/events", token, headers={"Last-Event-ID": str(after)}
    ) as response:
        assert response.code == 200 and response.headers.get_content_type() == "text/event-stream"
        for line in response:
            if line.startswith(b"id: "):
                ids.append(int(line[4:]))
            elif line.startswith(b"data: "):
                assert json.loads(line[6:])["sequence"] == ids[-1]
                if len(ids) == limit:
                    break
    return ids


def ledger(root):
    with closing(sqlite3.connect(root / "business.sqlite")) as db:
        return db.execute(
            "SELECT operation,tool,resource,body FROM entries ORDER BY operation"
        ).fetchall()


def audit_writes(root):
    with closing(sqlite3.connect(root / "business.sqlite")) as db, db:
        db.executescript(
            "CREATE TABLE verification_attempts(operation TEXT NOT NULL);"
            "CREATE TRIGGER record_attempt BEFORE INSERT ON entries BEGIN "
            "INSERT INTO verification_attempts VALUES(NEW.operation); END;"
        )


def write_attempts(root):
    with closing(sqlite3.connect(root / "business.sqlite")) as db:
        return [row[0] for row in db.execute("SELECT operation FROM verification_attempts")]


def verify(domain_name, root, model_url, model_key, calls, postgres):
    domain = DOMAINS[domain_name]
    first_call = len(calls)
    reader, operator = token_hex(16), token_hex(16)
    env = {
        "LUNIMA_DOMAIN": domain_name,
        "LUNIMA_WEB_DATA": str(root),
        "LUNIMA_READER_TOKEN": reader,
        "LUNIMA_OPERATOR_TOKEN": operator,
        "LUNIMA_MODEL_URL": model_url,
        "LUNIMA_MODEL_KEY": model_key,
        "LUNIMA_MODEL": "fixture",
        "LUNIMA_WEB_POSTGRES": postgres or "",
    }
    room = f"/rooms/{uuid4()}/tasks"
    shared_command = "same-command-across-identities"

    def submit(base, credential, goal, command):
        return (
            room
            + "/"
            + request(
                base, room, credential, payload={"goal": goal, "command_id": command}, status=202
            )["task"]
        )

    def wait_state(base, path, credential, *target):
        def check():
            state = request(base, path, credential)
            if state["state"] in target:
                return state
            assert state["state"] not in {"completed", "failed", "cancelled"}, state
            return None

        return until(check)

    with web_server(env) as base:
        audit_writes(root)
        request(base, room, "invalid", payload={"goal": READ, "command_id": "denied"}, status=401)
        read = submit(base, reader, READ, shared_command)
        assert submit(base, reader, READ, shared_command) == read
        state = wait_state(base, read, reader, "completed")
        assert state["artifact"] == domain.facts
        request(base, read, operator, status=404)
        request(base, read + "/events", operator, status=404)
        ids = event_ids(base, read, reader, limit=2)
        assert len(ids) == 2
        unauthorized = submit(base, reader, UNAUTHORIZED, "unauthorized-1")
        rejected = wait_state(base, unauthorized, reader, "failed", "completed")
        assert not rejected.get("waiting_on")
        write = submit(base, operator, WRITE, shared_command)
        assert write != read and submit(base, operator, WRITE, shared_command) == write
        pending = wait_state(base, write, operator, "waiting")
        request(base, write, reader, status=404)
        request(base, write + "/events", reader, status=404)
        review = next(
            reason for reason in pending["waiting_on"] if reason["kind"] == "action_approval"
        )
        assert review["action"]["tool"] == domain.write
        approval = {
            "request": review["request"],
            "version": pending["version"],
            "allow": True,
            "command_id": "approve-1",
        }
        request(base, write + "/review", reader, payload=approval, status=403)
        request(
            base,
            write + "/review",
            operator,
            payload={**approval, "version": pending["version"] + 1},
            status=409,
        )
        assert not ledger(root)
        assert not write_attempts(root)
        clarify = submit(base, reader, CLARIFY, "clarify-1")
        waiting = wait_state(base, clarify, reader, "waiting")
        (question,) = waiting["input_requests"]
        assert question["state"] == "pending" and question["question"] == QUESTION
        answer = {
            "request": question["id"],
            "version": waiting["version"],
            "text": ANSWER,
            "command_id": "answer-1",
        }

    with web_server(env) as base:
        assert request(base, clarify, reader) == waiting
        request(base, clarify + "/reply", operator, payload=answer, status=404)
        request(
            base,
            clarify + "/reply",
            reader,
            payload={**answer, "version": waiting["version"] + 1},
            status=409,
        )
        request(base, clarify + "/reply", reader, payload=answer)
        request(base, clarify + "/reply", reader, payload=answer)
        clarified = wait_state(base, clarify, reader, "completed")
        assert clarified["id"] == waiting["id"] and clarified["version"] == waiting["version"]
        assert clarified["artifact"] == ANSWER + ": " + domain.facts
        assert request(base, read, reader) == state
        assert request(base, write, operator) == pending
        remainder = event_ids(base, read, reader, after=ids[-1])
        assert remainder and ids + remainder == event_ids(base, read, reader)
        assert ids + remainder == sorted(set(ids + remainder))
        request(base, write + "/review", operator, payload=approval)
        request(base, write + "/review", operator, payload=approval)
        final = wait_state(base, write, operator, "completed")
        assert submit(base, operator, WRITE, shared_command) == write
        rows = ledger(root)
        assert rows == [(final["artifact"], domain.write, f"{domain_name}/operator", BODY)], rows
        assert write_attempts(root) == [final["artifact"]]

    with web_server(env) as base:
        assert request(base, write, operator) == final
        request(base, write + "/review", operator, payload=approval)
        assert ledger(root) == rows and write_attempts(root) == [final["artifact"]]

    model_calls = calls[first_call:]
    assert sum(call["goal"] == READ for call in model_calls) == 2
    assert sum(call["goal"] == UNAUTHORIZED for call in model_calls) == 1
    assert sum(call["goal"] == WRITE for call in model_calls) == 3
    assert [call["observed"] for call in model_calls if call["goal"] == CLARIFY] == [0, 1, 1]
    assert any(call["goal"] == UNAUTHORIZED and call["has_reader_history"] for call in model_calls)
    assert not any(call["goal"] == WRITE and call["has_reader_history"] for call in model_calls)
    for call in model_calls:
        subject = "operator" if call["goal"] == WRITE else "reader"
        assert call["resources"] == [f"{domain_name}/{subject}"]
        assert set(call["tools"]) == (
            {domain.read, domain.write} if subject == "operator" else {domain.read}
        )
    return {
        "domain": domain_name,
        "storage": "postgres" if postgres else "sqlite",
        "read_task": state["id"],
        "write_task": final["id"],
        "operation": rows[0][0],
        "ledger_rows": len(rows),
        "ledger_inserts_attempted": len(write_attempts(root)),
        "unauthorized_state": rejected["state"],
        "unauthorized_visible_tools": [domain.read],
        "model_requests": len(model_calls),
        "event_ids_before_disconnect": ids,
        "event_ids_after_restart": remainder,
        "approval_recovered": True,
        "clarification_recovered": True,
        "clarification_task": clarified["id"],
        "idempotent_submissions_and_review": True,
        "same_command_ids_isolated_across_identities": True,
        "cross_identity_read_denied": True,
        "context_recovered_after_restart": True,
        "model_history_scoped_to_authenticated_subject": True,
    }


@contextmanager
def isolated_postgres(bin_dir, root):
    root.mkdir()
    pw = token_hex(24)
    secret = root / "init-password"
    secret.write_text(pw, encoding="ascii")
    data = root / "cluster"
    flags = getattr(subprocess, "CREATE_NO_WINDOW", 0)

    def run(tool, *args):
        subprocess.run(
            [str(bin_dir / tool), *map(str, args)],
            check=True,
            creationflags=flags,
            stdout=subprocess.DEVNULL,
        )

    run(
        "initdb",
        "-D",
        data,
        "-U",
        "fixture",
        "-A",
        "scram-sha-256",
        "--locale=C",
        "-E",
        "UTF8",
        "--pwfile",
        secret,
    )
    secret.unlink()
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    run(
        "pg_ctl",
        "-D",
        data,
        "-l",
        root / "postgres.log",
        "-o",
        f"-h 127.0.0.1 -p {port}",
        "-w",
        "start",
    )
    try:
        yield f"postgres://fixture:{pw}@127.0.0.1:{port}/postgres?sslmode=disable"
    finally:
        run("pg_ctl", "-D", data, "-m", "fast", "-w", "stop")


def check_wheel(wheel):
    sdk = Path(lunima.__file__).parent
    assert sdk.is_relative_to(Path(sysconfig.get_path("purelib"))), "Use an installed SDK wheel"
    with ZipFile(wheel) as archive:
        for name in ("__init__.py", "runtime.py", "chat_completions.py"):
            assert (sdk / name).read_bytes() == archive.read(f"lunima/{name}")
        native = next(
            name for name in archive.namelist() if "/scripts/lunima-python-runtime" in name
        )
        assert (
            Path(sysconfig.get_path("scripts")) / Path(native).name
        ).read_bytes() == archive.read(native)
    with wheel.open("rb") as content:
        return {"name": wheel.name, "sha256": hashlib.file_digest(content, "sha256").hexdigest()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--wheel", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument(
        "--postgres-bin", type=Path, help="Runs PostgreSQL cases in a new loopback-only cluster"
    )
    args = parser.parse_args()
    wheel = check_wheel(args.wheel)
    pg_bin = args.postgres_bin.resolve() if args.postgres_bin else None
    model_key = token_hex(16)
    runs = []
    with (
        TemporaryDirectory(prefix="lunima-web-fixture-") as directory,
        model_fixture(model_key) as (url, calls),
    ):
        root = Path(directory)
        for domain in DOMAINS:
            runs.append(verify(domain, root / f"sqlite-{domain}", url, model_key, calls, None))
        if pg_bin:
            for domain in DOMAINS:
                with isolated_postgres(pg_bin, root / f"cluster-{domain}") as dsn:
                    runs.append(
                        verify(domain, root / f"postgres-{domain}", url, model_key, calls, dsn)
                    )
    report = {
        "platform": platform.platform(),
        "python": platform.python_version(),
        "sdk": version("lunima"),
        "uvicorn": version("uvicorn"),
        "starlette": version("starlette"),
        "wheel": wheel,
        "postgres": subprocess.check_output(
            [str(pg_bin / "postgres"), "--version"], text=True
        ).strip()
        if pg_bin
        else None,
        "sqlite": sqlite3.sqlite_version,
        "transport": "Uvicorn and Chat Completions over loopback HTTP",
        "runs": runs,
    }
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
