"""Replay cited evidence and memory lifecycles through an installed Lunima runtime."""

from __future__ import annotations

import argparse
import asyncio
import hashlib
import json
import os
import platform
import sys
import tempfile
from collections import Counter
from importlib.metadata import version
from pathlib import Path

from lunima import CollectionScope, Context
from lunima.retrieval import PostgresPassages

HERE = Path(__file__).resolve().parent


def digest(value):
    canonical = json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
    return hashlib.sha256(canonical.encode()).hexdigest()


def check_fixture(fixture, *, splits=("dev", "holdout")):
    sources, cases = fixture["sources"], fixture["cases"]
    documents = {(s["collection"], s["source"]): s for s in sources}
    if not sources or len(documents) != len(sources):
        raise ValueError("expected unique sources within each collection")
    for source in sources:
        if source["revision"] < 1 or not source["passages"]:
            raise ValueError(f"invalid source: {source['source']}")
        if any(not loc.strip() or not body.strip() for loc, body in source["passages"].items()):
            raise ValueError(f"empty passage or location: {source['source']}")
    collections = {s["collection"] for s in sources}
    if not cases or len({c["id"] for c in cases}) != len(cases):
        raise ValueError("expected distinct case IDs")
    questions = set()
    families = {}
    for case in cases:
        group, split, query = case["collection"], case["split"], case["query"].strip()
        if group not in collections or split not in splits or not query:
            raise ValueError(f"invalid question: {case['id']}")
        if (group, query) in questions:
            raise ValueError(f"duplicate question: {case['id']}")
        questions.add((group, query))
        family = (group, case["family"])
        if families.setdefault(family, split) != split:
            raise ValueError(f"paraphrase family occurs in both splits: {family}")
        for gold in case["gold"]:
            body = documents[(group, gold["source"])]["passages"][gold["location"]]
            if not gold["anchors"] or any(not a.strip() or a not in body for a in gold["anchors"]):
                raise ValueError(f"unverifiable supporting text: {case['id']}")
    return {
        "edition": fixture["provenance"]["edition"],
        "fixture_sha256": digest(fixture),
        "corpus_sha256": digest(sources),
        "questions_and_labels_sha256": digest(cases),
        "sources": len(sources),
        "passages": sum(len(s["passages"]) for s in sources),
        "questions": len(cases),
        "unanswerable": sum(not case["gold"] for case in cases),
        "families": len(families),
        "split_sizes": dict(Counter(case["split"] for case in cases)),
    }


def blog_holdout(cache, notes_corpus_hash):
    from retrieval import BASE, corpus_hashes, public_corpus, sha

    fixture = json.loads((HERE / "evidence_blog_blind.json").read_text(encoding="utf-8"))
    provenance = fixture["provenance"]
    notes = public_corpus(cache, range(127, 133), fetch_missing=False)
    article_hashes, snapshot_hash = corpus_hashes(notes)
    if snapshot_hash != provenance["blog_snapshot_sha256"]:
        raise ValueError("the public articles differ from the frozen blog snapshot")
    if notes_corpus_hash != provenance["notes_corpus_canonical_sha256"]:
        raise ValueError("the primary notes differ from the corpus used for the coverage check")

    locations = {}
    sources = []
    for article in sorted(notes):
        note = notes[article]
        source = f"{BASE}/article/{article}"
        lines = note["body"].splitlines(keepends=True)
        sections = [(0, "Preamble")] + [
            (i, line.removeprefix("## ").strip())
            for i, line in enumerate(lines)
            if line.startswith("## ")
        ]
        ends = [i for i, _ in sections[1:]] + [len(lines)]
        passages = {}
        for (start, heading), end in zip(sections, ends, strict=True):
            passage = "".join(lines[start:end]).rstrip()
            if not passage:
                continue
            if heading in passages:
                raise ValueError(f"duplicate section heading in article {article}: {heading}")
            passages[heading] = passage
            locations[source, heading] = (start + 1, end, lines)
        sources.append(
            {"collection": "blog", "source": source, "revision": 1, "passages": passages}
        )

    for case in fixture["cases"]:
        for gold in case["gold"]:
            first, last, lines = locations[gold["source"], gold["location"]]
            start, end = gold["lines"]
            if not (first <= start <= end <= last):
                raise ValueError(f"gold lines outside the original section: {case['id']}")
            if any(anchor not in "".join(lines[start - 1 : end]) for anchor in gold["anchors"]):
                raise ValueError(f"gold anchor outside the original line window: {case['id']}")

    fixture["sources"] = sources
    report = {
        "fixture": check_fixture(fixture, splits=("external",)),
        "provenance": provenance,
        "article_title_and_body_sha256": article_hashes,
        "article_body_sha256": {article: sha(note["body"]) for article, note in notes.items()},
        "notes_coverage": [
            {
                key: case[key]
                for key in ("id", "notes_status", "notes_gold", "notes_gap", "base_fact_overlap")
                if key in case
            }
            for case in fixture["cases"]
        ],
        "blog_host": fixture["blog_host"],
        "retrieval": {},
    }
    return fixture, report


async def replay(args, fixture, metadata, task_dsn, index_dsn, workspace):
    # Isolated Python mode leaves this checkout's evals directory off the import path.
    sys.path.insert(0, str(HERE))
    import psycopg
    from evidence_trace import evaluate_cases
    from memory_lifecycle import evaluate_memory
    from retrieval import MODEL, TOKENIZER, WEIGHTS, ChineseEncoder

    with psycopg.connect(index_dsn) as db:
        pg = db.execute("SHOW server_version").fetchone()[0]
        vector = db.execute("SELECT extversion FROM pg_extension WHERE extname='vector'").fetchone()
    encoder = None
    distributions = ["lunima", "psycopg"]
    if not args.lexical_only:
        if not vector:
            raise ValueError("the document test database requires the vector extension")
        encoder = ChineseEncoder(args.onnx, args.tokenizer)
        distributions += ["numpy", "onnxruntime", "tokenizers"]
    index = PostgresPassages(index_dsn, encoder=encoder, encoder_id=MODEL if encoder else "")
    index.initialize()
    methods = {"lexical": index.lexical}
    if encoder:
        methods["vector"] = index.vector
    report = {
        "suite": "cited-evidence-and-memory-v1",
        "fixture": metadata,
        "provenance": fixture["provenance"],
        "reference_host": "Grants the designated collection for each question.",
        "answerer": "extractive sentence selected by query-term coverage",
        "query_rewrite": "fixed question frames and keyword phrases",
        "software": {
            "python": platform.python_version(),
            "platform": platform.system(),
            "postgresql": pg,
            **{name: version(name) for name in distributions},
        },
        "encoder": (
            {
                "id": MODEL,
                "weights_sha256": WEIGHTS,
                "tokenizer_sha256": TOKENIZER,
                "pgvector": vector[0],
            }
            if encoder
            else None
        ),
        "retrieval": {},
        "memory": {},
    }
    cohorts = [(fixture, report)]
    if args.blog_cache:
        blog, report["external_blog"] = blog_holdout(args.blog_cache, metadata["corpus_sha256"])
        cohorts.append((blog, report["external_blog"]))
    databases = (
        ("sqlite", {"sqlite": workspace / "tasks.sqlite"}),
        ("postgres", {"postgres": task_dsn}),
    )
    for cohort, results in cohorts:
        # Each corpus gets its own index scope, including when an entire source was removed.
        ctx = Context("evidence-evaluation", results["fixture"]["corpus_sha256"], "replay", "agent")
        for source in cohort["sources"]:
            scope = CollectionScope.for_context(ctx, source["collection"])
            index.replace(scope, source["source"], source["revision"], source["passages"])
        for backend, database in databases:
            results["retrieval"][backend] = await evaluate_cases(
                cohort["cases"],
                cohort["sources"],
                methods=methods,
                database=database,
                max_bytes=args.max_bytes,
                max_passages=args.max_passages,
                context=ctx,
            )
    for backend, database in databases:
        report["memory"][backend] = await evaluate_memory(database)
    return report


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check-fixture", action="store_true", help="validate labels and splits")
    parser.add_argument(
        "--lexical-only", action="store_true", help="use PostgreSQL full text alone"
    )
    parser.add_argument("--onnx", type=Path, help="pinned BGE model_quantized.onnx")
    parser.add_argument("--tokenizer", type=Path, help="pinned BGE tokenizer.json")
    parser.add_argument("--max-bytes", type=int, default=1024, help="SDK context byte budget")
    parser.add_argument("--max-passages", type=int, default=5, help="ranked passages per query")
    parser.add_argument(
        "--blog-cache", type=Path, help="also replay the frozen public blog holdout"
    )
    parser.add_argument("--report", type=Path)
    args = parser.parse_args()
    fixture = json.loads((HERE / "evidence_cases.json").read_text(encoding="utf-8"))
    metadata = check_fixture(fixture)
    if args.check_fixture:
        if args.blog_cache:
            sys.path.insert(0, str(HERE))
            _, external = blog_holdout(args.blog_cache, metadata["corpus_sha256"])
            metadata["external_blog"] = external["fixture"]
        print(json.dumps(metadata, indent=2))
        return
    if not args.report or not (task_dsn := os.environ.get("LUNIMA_TEST_DATABASE_URL")):
        parser.error("set LUNIMA_TEST_DATABASE_URL to a dedicated test database and pass --report")
    if not args.lexical_only and (not args.onnx or not args.tokenizer):
        parser.error("supply --onnx and --tokenizer for vector comparison, or use --lexical-only")
    index_dsn = os.environ.get("LUNIMA_RETRIEVAL_TEST_URL", task_dsn)
    with tempfile.TemporaryDirectory(prefix="lunima-evidence-") as temp:
        report = asyncio.run(replay(args, fixture, metadata, task_dsn, index_dsn, Path(temp)))
    args.report.parent.mkdir(parents=True, exist_ok=True)
    args.report.write_text(
        json.dumps(report, ensure_ascii=False, indent=2, allow_nan=False) + "\n", encoding="utf-8"
    )
    runs = [("holdout", report["retrieval"])]
    if "external_blog" in report:
        runs.append(("external", report["external_blog"]["retrieval"]))
    for split, results in runs:
        for backend, result in results.items():
            print(f"{split}/{backend}: {len(result['rows'])} task traces")
            for item in result["summary"]:
                if item["collection"] == "all" and item["split"] == split:
                    counts = [
                        item[k] for k in ("hit_at_3", "citation_accuracy", "correct_abstentions")
                    ]
                    values = "  ".join(f"{c['numerator']}/{c['denominator']}" for c in counts)
                    print(
                        f"  {item['method']}/{item['query_mode']}: top3, citations, abstentions  {values}"
                    )
    print(f"Full per-task evidence: {args.report}")
    if any(
        "error" in row for _, results in runs for run in results.values() for row in run["rows"]
    ):
        raise SystemExit("a host callback failed; see the affected task in the report")


if __name__ == "__main__":
    main()
