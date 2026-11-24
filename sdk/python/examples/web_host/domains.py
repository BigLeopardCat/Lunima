"""Two sample domains using the same model, runtime and HTTP handlers."""

import json
import sqlite3
from contextlib import closing
from dataclasses import dataclass
from pathlib import Path

from lunima import Reconciliation, Tool, ToolCall, ToolDefinition


@dataclass(frozen=True)
class Domain:
    instructions: str
    read: str
    write: str
    facts: str
    write_description: str


DOMAINS = {
    "equipment": Domain(
        "Help with equipment loans. Read the policy before proposing a loan request.",
        "equipment.policy",
        "equipment.request",
        "Laptops can be borrowed for seven days. A request records interest; pickup is separate.",
        "Record an equipment loan request for the authenticated user.",
    ),
    "editorial": Domain(
        "Help editors prepare a publication. Read the style guide before recording a pitch.",
        "editorial.guide",
        "editorial.pitch",
        "A pitch needs one topic and a proposed audience. An accepted pitch remains a draft.",
        "Record an editorial pitch for the authenticated user.",
    ),
}


def domain_tools(domain: Domain, ledger: Path) -> dict[str, Tool]:
    with closing(sqlite3.connect(ledger)) as db, db:
        db.execute(
            "CREATE TABLE IF NOT EXISTS entries(operation TEXT PRIMARY KEY, "
            "tool TEXT NOT NULL, resource TEXT NOT NULL, body TEXT NOT NULL)"
        )

    def record(call: ToolCall) -> str:
        body = json.loads(call.input)["text"]
        with closing(sqlite3.connect(ledger)) as db, db:
            db.execute(
                "INSERT INTO entries VALUES (?, ?, ?, ?) ON CONFLICT(operation) DO NOTHING",
                (call.operation, call.tool, call.resource, body),
            )
            row = db.execute(
                "SELECT tool,resource,body FROM entries WHERE operation=?", (call.operation,)
            ).fetchone()
            if row != (call.tool, call.resource, body):
                raise ValueError("Operation ID already belongs to a different request")
        return call.operation

    def reconcile(call: ToolCall) -> Reconciliation:
        with closing(sqlite3.connect(ledger)) as db:
            row = db.execute(
                "SELECT tool,resource,body FROM entries WHERE operation=?", (call.operation,)
            ).fetchone()
        if row is None:
            return Reconciliation.safe_to_retry()
        if row == (call.tool, call.resource, json.loads(call.input)["text"]):
            return Reconciliation.applied(call.operation)
        return Reconciliation.unknown("The stored business record differs from this operation")

    return {
        domain.read: Tool(
            lambda call: domain.facts,
            definition=ToolDefinition(
                "Read the current policy for this domain.",
                {"type": "object", "properties": {}, "additionalProperties": False},
                "read",
                "Returns the published policy text.",
            ),
        ),
        domain.write: Tool(
            record,
            reconcile=reconcile,
            definition=ToolDefinition(
                domain.write_description,
                {
                    "type": "object",
                    "properties": {"text": {"type": "string", "minLength": 1, "maxLength": 1000}},
                    "required": ["text"],
                    "additionalProperties": False,
                },
                "write",
                "Returns the business record ID after the write commits.",
            ),
        ),
    }
