"""Keep simulation claims and outcomes across process restarts."""

from __future__ import annotations

import json
import os
import sqlite3
import time
from collections.abc import Iterator
from contextlib import closing, contextmanager
from pathlib import Path


@contextmanager
def run_lock(output: Path) -> Iterator[None]:
    """Hold an OS-released lock while the runner owns in-flight claims."""
    with (output / "run.lock").open("a+b") as lock:
        try:
            if os.name == "nt":
                import msvcrt

                lock.seek(0)
                msvcrt.locking(lock.fileno(), msvcrt.LK_NBLCK, 1)
            else:
                import fcntl

                fcntl.flock(lock.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
        except OSError as error:
            raise RuntimeError(f"Another process is running this plan: {output}") from error
        yield


class Ledger:
    def __init__(self, connection: sqlite3.Connection, plan: dict):
        self.connection = connection
        self.connection.row_factory = sqlite3.Row
        self.connection.executescript("""
            CREATE TABLE IF NOT EXISTS run (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                plan TEXT NOT NULL,
                stop TEXT
            );
            CREATE TABLE IF NOT EXISTS cleared_stops (
                cleared_at REAL NOT NULL,
                stop TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS simulations (
                arm TEXT NOT NULL,
                task TEXT NOT NULL,
                trial INTEGER NOT NULL,
                seed INTEGER NOT NULL,
                status TEXT NOT NULL,
                started_at REAL NOT NULL,
                finished_at REAL,
                outcome TEXT,
                PRIMARY KEY (arm, task, trial)
            );
            """)
        with self.connection:
            self.connection.execute(
                "INSERT OR IGNORE INTO run(id, plan) VALUES (1, ?)", (json.dumps(plan),)
            )
        saved = self.connection.execute("SELECT plan FROM run").fetchone()["plan"]
        if plan != json.loads(saved):
            raise ValueError("Existing ledger belongs to a different plan")

    def recover(self) -> None:
        with self.connection:
            self.connection.execute(
                """UPDATE simulations SET status = 'interrupted', outcome = ?
                   WHERE status = 'running'""",
                (json.dumps({"error_type": "previous_process_ended"}),),
            )

    def claim(self, arm: str, task: str, trial: int, seed: int) -> bool:
        with self.connection:
            cursor = self.connection.execute(
                """INSERT OR IGNORE INTO simulations
                   (arm, task, trial, seed, status, started_at)
                   SELECT ?, ?, ?, ?, 'running', ? FROM run WHERE stop IS NULL""",
                (arm, task, trial, seed, time.time()),
            )
        return cursor.rowcount == 1

    def finish(self, arm: str, task: str, trial: int, status: str, outcome: dict) -> None:
        with self.connection:
            cursor = self.connection.execute(
                """UPDATE simulations SET status = ?, finished_at = ?, outcome = ?
                   WHERE arm = ? AND task = ? AND trial = ? AND status = 'running'""",
                (status, time.time(), json.dumps(outcome, ensure_ascii=False), arm, task, trial),
            )
        if cursor.rowcount != 1:
            raise ValueError(f"Simulation claim has already ended: {arm}/{task}/{trial}")

    def stop_reason(self) -> dict | None:
        stop = self.connection.execute("SELECT stop FROM run").fetchone()["stop"]
        return json.loads(stop) if stop else None

    def resume_broker(self) -> None:
        stop = self.stop_reason()
        if stop != {"status": 503, "reason": "broker_unavailable"}:
            raise ValueError("Only broker-unavailable HTTP 503 stops can be resumed")
        with self.connection:
            self.connection.execute(
                "INSERT INTO cleared_stops (cleared_at, stop) VALUES (?, ?)",
                (time.time(), json.dumps(stop)),
            )
            self.connection.execute("UPDATE run SET stop = NULL WHERE id = 1")

    def cleared_stops(self) -> list[dict]:
        rows = self.connection.execute(
            "SELECT cleared_at, stop FROM cleared_stops ORDER BY cleared_at"
        )
        return [{"at": row["cleared_at"], **json.loads(row["stop"])} for row in rows]

    def records(self) -> Iterator[dict]:
        rows = self.connection.execute("SELECT * FROM simulations ORDER BY trial, task, arm")
        for row in rows:
            record = dict(row)
            if row["outcome"] is not None:
                record.update(json.loads(row["outcome"]))
            del record["outcome"]
            yield record


def stop_run(path: Path, reason: dict) -> None:
    with closing(sqlite3.connect(path, timeout=30)) as connection, connection:
        connection.execute("UPDATE run SET stop = ? WHERE stop IS NULL", (json.dumps(reason),))
