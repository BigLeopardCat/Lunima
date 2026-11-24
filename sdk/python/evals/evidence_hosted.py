"""Score the desktop provider's four public evidence replays against the originating SDK matrix."""

from __future__ import annotations

import argparse
import hashlib
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent


def score_replies(matrix_bytes, responses, fixture):
    # The source wheel can be exercised from a checkout with python -I.
    sys.path.insert(0, str(HERE))
    from evidence import check_fixture
    from evidence_trace import _gold, _score, summarize

    matrix = json.loads(matrix_bytes)
    digest = hashlib.sha256(matrix_bytes).hexdigest()
    fixture_hash = check_fixture(fixture)["fixture_sha256"]
    if (
        responses["suite"] != "hosted-evidence-replay-v1"
        or responses["matrix_sha256"] != digest
        or responses["fixture_sha256"] != fixture_hash
        or matrix["fixture"]["fixture_sha256"] != fixture_hash
    ):
        raise ValueError("response file, SDK observations and frozen fixture must match")
    rows = {
        row["id"]: row
        for row in matrix["retrieval"]["sqlite"]["rows"]
        if row["method"] == "lexical" and row["query_mode"] == "raw"
    }
    docs = {(src["collection"], src["source"]): src for src in fixture["sources"]}
    cases = [
        next(
            case
            for case in fixture["cases"]
            if case["split"] == "holdout"
            and case["collection"] == collection
            and bool(case["gold"]) == answerable
        )
        for collection in ("blog", "python")
        for answerable in (True, False)
    ]
    scored = []
    for case, sample in zip(cases, responses["replies"], strict=True):
        if sample["id"] != case["id"]:
            raise ValueError("hosted replay must use the four predetermined cases in order")
        # Keep the real host routing/ranking/admission observations. Replace only the answerer.
        row = dict(rows[case["id"]], response=None, elapsed_ms=sample["elapsed_ms"])
        reply = sample["reply"]
        if "error" in reply:
            row["error"] = {"stage": "answer_error", "type": reply["error"]}
        else:
            try:
                row["response"] = json.loads(reply["raw"])
            except json.JSONDecodeError:
                row["error"] = {"stage": "answer_error", "type": "invalid_json"}
        row["score"] = _score(row, _gold(case, docs))
        scored.append(row)
    return {
        "suite": "hosted-evidence-replay-v1",
        "model": responses["model"],
        "input": "Replay of recorded SQLite / PostgreSQL full-text / raw-query SDK callback inputs",
        "matrix_sha256": digest,
        "fixture_sha256": fixture_hash,
        "summary": summarize(scored),
        "rows": scored,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--matrix", type=Path, required=True)
    parser.add_argument("--replies", type=Path, required=True)
    parser.add_argument("--report", type=Path, required=True)
    args = parser.parse_args()
    if args.report.resolve() in (args.matrix.resolve(), args.replies.resolve()):
        parser.error("choose a separate output file for the score")
    report = score_replies(
        args.matrix.read_bytes(),
        json.loads(args.replies.read_text(encoding="utf-8")),
        json.loads((HERE / "evidence_cases.json").read_text(encoding="utf-8")),
    )
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )
    print(f"Scored {len(report['rows'])} hosted responses in {args.report}")


if __name__ == "__main__":
    main()
