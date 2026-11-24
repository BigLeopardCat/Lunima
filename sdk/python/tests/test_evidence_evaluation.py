"""The evidence grader must separate source matches, missing facts and abstentions."""

import runpy
import tempfile
import unittest
from pathlib import Path

from lunima import CollectionScope, Passage

EVAL = runpy.run_path(str(Path(__file__).resolve().parents[1] / "evals" / "evidence_trace.py"))


class EvidenceEvaluation(unittest.IsolatedAsyncioTestCase):
    async def test_real_model_input_grading_and_denominators(self):
        url = "fixture:desk"
        body = "Collect the parcel on Tuesday. Show the original ticket."
        sources = [
            {"source": url, "collection": "desk", "revision": 4, "passages": {"pickup": body}}
        ]
        label = {"source": url, "location": "pickup", "anchors": ["Tuesday", "original ticket"]}
        cases = [
            {
                "id": "full",
                "split": "holdout",
                "query": "When and what ticket?",
                "collection": "desk",
                "gold": [label],
            },
            {
                "id": "partial",
                "split": "holdout",
                "query": "What do I show on pickup day?",
                "collection": "desk",
                "gold": [label],
            },
            {
                "id": "unknown",
                "split": "dev",
                "query": "Who booked?",
                "collection": "desk",
                "gold": [],
            },
            {
                "id": "interrupted",
                "split": "dev",
                "query": "Upstream outage",
                "collection": "desk",
                "gold": [label],
            },
        ]

        def method(request):
            if request.query == "Upstream outage":
                raise TimeoutError("synthetic")
            return [
                Passage(
                    CollectionScope.for_context(request.context, "desk"), url, "pickup", 4, body
                )
            ]

        def answer(question, items):
            if question == "Who booked?":
                return {"answer": None, "citation": None}
            (item,) = items
            quote = (
                item["text"] if question == "When and what ticket?" else "Show the original ticket."
            )
            return {
                "answer": quote,
                "citation": {
                    "source": item["source"],
                    "location": item["location"],
                    "revision": item["revision"],
                    "quote": quote,
                },
            }

        with tempfile.TemporaryDirectory() as directory:
            report = await EVAL["evaluate_cases"](
                cases,
                sources,
                methods={"fixture": method},
                database={"sqlite": Path(directory) / "tasks.sqlite"},
                answerer=answer,
                rewriter=str.lower,
            )
        rows = {row["id"]: row for row in report["rows"] if row["query_mode"] == "raw"}
        self.assertEqual(rows["full"]["admitted"][0]["text"], body)
        self.assertIsNone(rows["full"]["score"]["first_failure"])
        self.assertEqual(rows["partial"]["score"]["gold_rank"], 1)
        self.assertTrue(rows["partial"]["score"]["gold_admitted"])
        self.assertTrue(rows["partial"]["score"]["quote_visible"])
        self.assertEqual(rows["partial"]["score"]["first_failure"], "answer_support")
        self.assertTrue(rows["interrupted"]["dispatched"])
        self.assertEqual(rows["interrupted"]["score"]["first_failure"], "retrieval_error")
        self.assertEqual(rows["interrupted"]["state"], "failed")
        (summary,) = [
            group
            for group in report["summary"]
            if group["collection"] == group["split"] == "all" and group["query_mode"] == "raw"
        ]
        self.assertEqual(
            summary["citation_accuracy"], {"numerator": 1, "denominator": 2, "rate": 0.5}
        )
        self.assertEqual(summary["supported_answers"]["denominator"], 3)
        self.assertEqual(summary["hit_at_3"]["numerator"], 2)
        self.assertEqual(
            summary["correct_abstentions"], {"numerator": 1, "denominator": 1, "rate": 1.0}
        )
        self.assertEqual(report["controls"]["no_grant"]["model_calls"], 1)
        self.assertEqual(report["controls"]["no_grant"]["retrieval_calls"], 0)
        self.assertEqual(report["controls"]["foreign_subject"]["admitted"], [])
