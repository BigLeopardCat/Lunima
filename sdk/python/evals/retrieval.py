"""Replay independently observed public search misses against two PostgreSQL indexes."""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import platform
from importlib.metadata import version
from pathlib import Path
from urllib.request import urlopen

from lunima import CollectionScope, Context, RetrievalRequest
from lunima.retrieval import PostgresPassages

HERE = Path(__file__).resolve().parent
BASE = "https://saudade.site"
MODEL = "Xenova/bge-small-zh-v1.5@75c43b069aac4d136ba6bc1122f995fedcfd2781"
WEIGHTS = "15b717c382bcb518ba457b93ea6850ede7f4f1cd8937454aa06972366cd19bcc"
TOKENIZER = "48cea5d44424912a6fd1ea647bf4fe50b55ab8b1e5879c3275f80e339e8fae26"
QUERY_PREFIX = "为这个句子生成表示以用于检索相关文章："


def sha(text):
    return hashlib.sha256(text.encode("utf-8")).hexdigest()


def write(path, data):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(data, ensure_ascii=False, indent=2) + "\n", encoding="utf-8")


def public_corpus(cache, ids, *, fetch_missing=True):
    if cache.is_file():
        notes = json.loads(cache.read_text(encoding="utf-8"))
    elif fetch_missing:
        notes = {}
        for article in ids:
            with urlopen(f"{BASE}/api/public/notes/{article}", timeout=20) as response:
                data = json.load(response)["data"]
            if (
                data["is_public"] is not True
                or data["status"] != "public"
                or data["key"] != article
            ):
                raise ValueError(f"article {article} is unavailable as a public note")
            notes[str(article)] = {"title": data["noteTitle"], "body": data["noteContent"]}
        write(cache, notes)
    else:
        raise ValueError(f"provide the saved public article cache: {cache}")
    if set(notes) != {str(i) for i in ids}:
        raise ValueError("cached public article IDs do not match the evaluation set")
    return notes


def corpus_hashes(notes):
    articles = {
        article: sha(note["title"] + "\n" + note["body"]) for article, note in notes.items()
    }
    return articles, sha(json.dumps(articles, sort_keys=True))


class ChineseEncoder:
    def __init__(self, onnx, tokenizer):
        import numpy
        import onnxruntime
        from tokenizers import Tokenizer

        for file, expected in ((onnx, WEIGHTS), (tokenizer, TOKENIZER)):
            if hashlib.sha256(file.read_bytes()).hexdigest() != expected:
                raise ValueError(f"model file digest differs from the pinned revision: {file}")
        self.np = numpy
        options = onnxruntime.SessionOptions()
        options.intra_op_num_threads = 2
        options.inter_op_num_threads = 1
        self.session = onnxruntime.InferenceSession(
            str(onnx), sess_options=options, providers=["CPUExecutionProvider"]
        )
        self.tokenizer = Tokenizer.from_file(str(tokenizer))
        self.tokenizer.enable_truncation(max_length=512)
        self.tokenizer.enable_padding(pad_id=self.tokenizer.token_to_id("[PAD]"), pad_token="[PAD]")

    def __call__(self, texts, *, query):
        encoding = self.tokenizer.encode_batch([QUERY_PREFIX + s if query else s for s in texts])
        arrays = {
            "input_ids": [e.ids for e in encoding],
            "attention_mask": [e.attention_mask for e in encoding],
            "token_type_ids": [e.type_ids for e in encoding],
        }
        inputs = {
            i.name: self.np.asarray(arrays[i.name], dtype=self.np.int64)
            for i in self.session.get_inputs()
        }
        hidden = self.session.run(None, inputs)[0]
        pooled = hidden[:, 0, :]
        return (pooled / self.np.linalg.norm(pooled, axis=1, keepdims=True)).tolist()


def chunks(note):
    # Locations use 1-based inclusive Unicode offsets in the original Markdown body.
    body = note["body"]
    passages = {}
    for start in range(0, len(body), 320):
        end = min(start + 400, len(body))
        passages[f"chars {start + 1}–{end}"] = f"{note['title']}\n{body[start:end]}"
        if end == len(body):
            break
    return passages


def summary(ranks):
    return {
        "queries": len(ranks),
        "hit_at_1": sum(r == 1 for r in ranks),
        "hit_at_3": sum(bool(r and r <= 3) for r in ranks),
        "mrr": round(sum(1 / r if r else 0 for r in ranks) / len(ranks), 4),
    }


def main():
    import psycopg

    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--onnx", required=True, type=Path)
    parser.add_argument("--tokenizer", required=True, type=Path)
    parser.add_argument("--cache", required=True, type=Path)
    parser.add_argument("--report", required=True, type=Path)
    parser.add_argument(
        "--allow-corpus-change",
        action="store_true",
        help="run on changed public articles and record their new digest",
    )
    args = parser.parse_args()
    fixture = json.loads((HERE / "retrieval_cases.json").read_text(encoding="utf-8"))
    cases = fixture["cases"]
    notes = public_corpus(args.cache, [c["article"] for c in cases])
    hashes, corpus_id = corpus_hashes(notes)
    if corpus_id != fixture["corpus_sha256"] and not args.allow_corpus_change:
        raise ValueError(
            "public articles differ from the reference corpus; use its saved cache "
            "or --allow-corpus-change to measure the new corpus"
        )
    dsn = os.environ["LUNIMA_RETRIEVAL_TEST_URL"]
    encoder = ChineseEncoder(args.onnx, args.tokenizer)
    index = PostgresPassages(dsn, encoder=encoder, encoder_id=MODEL)
    index.initialize()
    ctx = Context("public-evaluation", corpus_id, "replay", "reader")
    scope = CollectionScope.for_context(ctx, "public-notes")
    count = 0
    for article, note in notes.items():
        parts = chunks(note)
        index.replace(scope, f"{BASE}/article/{article}", 1, parts)
        count += len(parts)
    if count > 100:
        raise ValueError("the fixture exceeds the maximum ranking depth")
    with psycopg.connect(dsn) as db:
        pg = db.execute("SHOW server_version").fetchone()[0]
        pgvector = db.execute(
            "SELECT extversion FROM pg_extension WHERE extname='vector'"
        ).fetchone()[0]
    results = []
    for case in cases:
        item = dict(case)
        request = RetrievalRequest(ctx, (scope.collection,), case["query"], count)
        for method in [index.lexical, index.vector]:
            hits = method(request)
            ranked = list(dict.fromkeys(h.source for h in hits))
            expected = f"{BASE}/article/{case['article']}"
            item[method.__name__] = {
                "rank": ranked.index(expected) + 1 if expected in ranked else None,
                "order": [int(source.rsplit("/", 1)[1]) for source in ranked],
                "top_location": hits[0].location if hits else None,
            }
        results.append(item)
    report = {
        "platform": platform.system(),
        "architecture": platform.machine(),
        "python": platform.python_version(),
        "distributions": {
            name: version(name)
            for name in ("lunima", "psycopg", "onnxruntime", "tokenizers", "numpy")
        },
        "provenance": fixture["provenance"],
        "host": fixture["host"],
        "host_commit": fixture["host_commit"],
        "postgresql": pg,
        "pgvector": pgvector,
        "encoder": MODEL,
        "model_sha256": WEIGHTS,
        "tokenizer_sha256": TOKENIZER,
        "query_prefix": QUERY_PREFIX,
        "corpus_sha256": corpus_id,
        "article_sha256": hashes,
        "documents": len(notes),
        "passages": count,
        "dispatch": {"attempted": sum(c["dispatched"] for c in cases), "eligible": len(cases)},
        "public_site_original": summary([c["public_rank"] for c in cases]),
        "public_site_keyword_control": summary([c["keyword_rank"] for c in cases]),
        "lexical": summary([c["lexical"]["rank"] for c in results]),
        "vector": summary([c["vector"]["rank"] for c in results]),
        "cases": results,
    }
    write(args.report, report)
    print(
        json.dumps(
            {k: report[k] for k in ("dispatch", "public_site_original", "lexical", "vector")}
        )
    )


if __name__ == "__main__":
    main()
