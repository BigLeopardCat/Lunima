"""Keep simulation claims and outcomes across process restarts."""

from __future__ import annotations

import json
import os
import sqlite3
import time
from collections.abc import Iterator
from contextlib import closing, contextmanager
from pathlib import Path

from tau2_lunima.rate_limit import cooldown_deadline

CANARY_RECORD = """
    SELECT c.arm, c.task, c.trial, c.preflight_at, c.previous_stop, s.status
    FROM quota_canary c JOIN simulations s USING (arm, task, trial)
    ORDER BY c.id DESC LIMIT 1
"""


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
            CREATE TABLE IF NOT EXISTS quota_canary (
                id INTEGER PRIMARY KEY,
                arm TEXT NOT NULL,
                task TEXT NOT NULL,
                trial INTEGER NOT NULL,
                preflight_at REAL NOT NULL,
                previous_stop TEXT NOT NULL UNIQUE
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

    def claim_canary(self, arm: str, task: str, trial: int, seed: int, preflight_at: float) -> bool:
        with self.connection:
            self.connection.execute("BEGIN IMMEDIATE")
            stop = self.stop_reason()
            key = json.dumps(stop, sort_keys=True)
            if (
                not unknown_429(stop)
                or self.connection.execute(
                    "SELECT 1 FROM quota_canary WHERE previous_stop = ?", (key,)
                ).fetchone()
            ):
                raise ValueError("This ledger does not permit a new unknown-429 canary")
            claim = self.connection.execute(
                """INSERT OR IGNORE INTO simulations
                   (arm, task, trial, seed, status, started_at) VALUES (?, ?, ?, ?, 'running', ?)""",
                (arm, task, trial, seed, time.time()),
            )
            if claim.rowcount != 1:
                return False
            self.connection.execute(
                """INSERT INTO quota_canary (arm, task, trial, preflight_at, previous_stop)
                   VALUES (?, ?, ?, ?, ?)""",
                (arm, task, trial, preflight_at, key),
            )
        return True

    def canary(self) -> dict | None:
        return load_canary(self.connection)

    def resume_verified_canary(self, preflight_at: float) -> None:
        with self.connection:
            self.connection.execute("BEGIN IMMEDIATE")
            stop = self.stop_reason()
            if not successful_canary(stop, self.canary()):
                raise ValueError("The active unknown 429 has no matching successful canary")
            self._clear_stop(
                stop | {"via": "verified_quota_canary", "preflight_at": preflight_at}, time.time()
            )

    def stop_reason(self) -> dict | None:
        stop = self.connection.execute("SELECT stop FROM run").fetchone()["stop"]
        return json.loads(stop) if stop else None

    def resume_broker(self) -> None:
        with self.connection:
            self.connection.execute("BEGIN IMMEDIATE")
            stop = self.stop_reason()
            if stop != {"status": 503, "reason": "broker_unavailable"}:
                raise ValueError("Only broker-unavailable HTTP 503 stops can be resumed")
            self._clear_stop(stop, time.time())

    def next_cooldown(self) -> float | None:
        deadline = cooldown_deadline(self.stop_reason())
        if deadline is not None and not any(
            stop["reason"] == "short_rate_limit" for stop in self.cleared_stops()
        ):
            return deadline
        return None

    def resume_cooldown(self, now: float) -> bool:
        with self.connection:
            self.connection.execute("BEGIN IMMEDIATE")
            deadline = self.next_cooldown()
            active = self.connection.execute(
                "SELECT 1 FROM simulations WHERE status = 'running' LIMIT 1"
            ).fetchone()
            if deadline is None or now < deadline or active:
                return False
            self._clear_stop(self.stop_reason(), now)
        return True

    def _clear_stop(self, stop: dict, now: float) -> None:
        self.connection.execute(
            "INSERT INTO cleared_stops (cleared_at, stop) VALUES (?, ?)", (now, json.dumps(stop))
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
        connection.execute("BEGIN IMMEDIATE")
        previous = connection.execute("SELECT stop FROM run WHERE id = 1").fetchone()[0]
        previous = json.loads(previous) if previous else None
        selected = preferred_stop(previous, reason)
        if selected != previous:
            connection.execute("UPDATE run SET stop = ? WHERE id = 1", (json.dumps(selected),))


def preferred_stop(previous: dict | None, latest: dict) -> dict:
    """A late terminal response can strengthen an existing temporary stop."""
    if previous is None:
        return latest
    if (deadline := cooldown_deadline(previous)) is not None:
        next_deadline = cooldown_deadline(latest)
        return latest if next_deadline is None or next_deadline > deadline else previous
    if previous.get("status") == 503 and latest.get("status") in {401, 402, 403, 429}:
        return latest
    if unknown_429(previous) and latest != previous:
        if latest.get("status") in {401, 402, 403} or latest.get("reason") == "quota":
            return latest
        if latest.get("status") == 429:
            return latest | {"reason": "rate_limit"}
        return previous | {"new_stop": latest}
    return previous


def unknown_429(stop: dict | None) -> bool:
    return bool(stop and stop.get("status") == 429 and stop.get("reason") == "rate_limit")


def successful_canary(stop: dict | None, canary: dict | None) -> bool:
    return bool(
        unknown_429(stop)
        and canary
        and canary["status"] == "scored"
        and canary["previous_stop"] == stop
    )


def load_canary(connection: sqlite3.Connection) -> dict | None:
    row = connection.execute(CANARY_RECORD).fetchone()
    return dict(row) | {"previous_stop": json.loads(row["previous_stop"])} if row else None


def read_canary(path: Path) -> dict | None:
    with closing(
        sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True, timeout=30)
    ) as connection:
        if not connection.execute(
            "SELECT 1 FROM sqlite_schema WHERE name = 'quota_canary'"
        ).fetchone():
            return None
        connection.row_factory = sqlite3.Row
        return load_canary(connection)


def read_stop(path: Path) -> dict | None:
    if not path.is_file():
        return None
    with closing(
        sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True, timeout=30)
    ) as connection:
        row = connection.execute("SELECT stop FROM run WHERE id = 1").fetchone()
    return json.loads(row[0]) if row and row[0] else None
