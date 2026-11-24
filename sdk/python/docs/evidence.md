# Cited evidence and memory evaluation

English · [简体中文](evidence.zh-CN.md)

The local replay uses an installed Lunima wheel to submit real tasks on SQLite and PostgreSQL. Both task stores query the same PostgreSQL document index. The reference host grants the named collection, runs PostgreSQL full-text search or BGE cosine search, and records what the Python callback actually sees. Each method runs with the original question and a fixed keyword rewrite. The deterministic reader extracts one sentence or line from admitted evidence, or abstains. [SDK retrieval contract](retrieval.md) · [Replay entry point](../evals/evidence.py)

## Frozen primary questions

The primary corpus has 75 Chinese evidence notes from six Saudade Blog articles and twelve Python 3.13 library reference pages. Its 41 authored questions include 20 development and 21 held-out questions. Four questions in each split have no sufficient source passage. Paraphrase families stay in one split. Two agents independently labeled evidence before seeing rankings or answers. They agreed on all 41 answerability labels and 40 complete sets of locations. The added alternative for `b08` was frozen before replay. The canonical fixture SHA-256 is `ae984b5d5d469b305cd6b96b88bee322a00680d79c2bc101cfc9ac247e3ef3ae`. The questions and notes are public test material with agent labels. [Primary corpus, labels, and provenance](../evals/evidence_cases.json)

The run used Windows, Python 3.12.11, Lunima 0.3.1, PostgreSQL 17.12 and pgvector 0.8.7, with a 1,024-byte evidence budget and up to five candidate passages per query. Both task stores produced the same counts on the 21 primary holdout questions.

| Retrieval | Gold in top 3 | Gold admitted | Supported answers | Supported citations | Correct abstentions |
| --- | ---: | ---: | ---: | ---: | ---: |
| Full-text, original | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| Full-text, rewritten | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| Vector, original | 16/17 | 16/17 | 4/17 | 4/5 | 4/4 |
| Vector, rewritten | 15/17 | 15/17 | 4/17 | 4/5 | 4/4 |

The denominators count answerable questions, supplied citations and unanswerable questions, respectively. A supported citation supplies an exact quote from an admitted passage, with matching source, location and revision. The quote must contain every labeled factual span for one sufficient passage. After full-text search on original questions, 12 of the 16 questions with admitted gold still had an absent or insufficient answer. The task traces expose that loss at the reader and report first failures at dispatch, ranking, context admission, answer or citation. Synthetic controls exercise these distinctions, including zero retrieval calls for a missing grant and zero model-visible evidence when a retriever returns a foreign subject's passage.

## External blog holdout

The independently operated Saudade Blog host authored and froze eight questions before replay. Six have sufficient evidence in the original articles and two ask for values absent from that six-article scope. Some questions revisit facts covered by the primary fixture. The external replay indexes 21 passages from the six original Markdown bodies, using complete `##` sections plus any preambles. Cache verification binds each title and body to the frozen snapshot and checks the gold anchors within their original line windows. The primary paraphrased notes support H03 and H04 and omit part of the required evidence for H01, H02, H05 and H06. Both corpora lack the requested facts in H07 and H08. The note gaps contribute zero ranking, admission or answer failures to the external replay. [External labels, hashes, and host trace provenance](../evals/evidence_blog_blind.json)

Using the deployed worker with SDK 0.2.0 and a disposable SQLite database, the blog host observed **0/8** search dispatches. H03 returned an unrelated search-navigation FAQ and the other seven went to a human. A separate exact quoted title triggered search and returned article IDs `[129, 127, 131, 128, 130]`. That control verified dispatch tracking in the deployed worker. The local reference host uses explicit collection grants, and its scores apply to the frozen document index. [External worker observations](../evals/evidence_blog_blind.json)

Both task stores dispatched all eight authorized queries in each local variant. A predetermined 8,192-byte sensitivity run used the same sections, candidate limit, queries, and reader as the 1,024-byte run.

| Retrieval | Gold in top 3 at both budgets | Gold admitted at 1,024 bytes | Gold admitted at 8,192 bytes |
| --- | ---: | ---: | ---: |
| Full-text, original | 4/6 | 2/6 | 5/6 |
| Full-text, rewritten | 4/6 | 2/6 | 5/6 |
| Vector, original | 4/6 | 0/6 | 4/6 |
| Vector, rewritten | 3/6 | 0/6 | 4/6 |

Every variant produced **0/6** supported answers and **2/2** correct abstentions at both budgets. The reader supplied zero citations at 1,024 bytes and one insufficient citation per variant at 8,192 bytes. With full-text search on the original question at 8,192 bytes, H03's supporting section reached the model at rank four. H04's section fell outside the five candidates. Four answerable questions with admitted gold received no answer. The H05 reply cited a visible sentence that omitted the requested information.

## Hosted reader and durable memory

The Windows desktop provider replayed four predetermined questions using the admitted evidence from the SQLite, full-text, original-question primary run. `deepseek-v4.1-flash` gave supported citations for both answerable prompts and correctly abstained on one of two missing-answer prompts. The remaining prompt ended in a transport error and counts as a failed outcome. This small sample measures the reader using recorded evidence. The provider received only the four authored questions and verified public passages. [Desktop replay](../../../apps/desktop/src-tauri/src/integrations/models/evidence_eval.rs) · [Reply scorer](../evals/evidence_hosted.py)

The local replay also checks a synthetic job preference across four native runtime starts on each store. Granted new conversations saw the Asian preference at revision 1 and the European correction at revision 2, with their source task and conversation. Revision 3 forgot the value. Later callbacks, including one back in the original conversation without a history grant, saw no preference. The wrong subject, wrong topic and missing grant exposed no memory. A foreign mutation returned `not_found`, an old revision returned `conflict`, and replaying the old command returned the original revision 1 receipt while the revision 3 tombstone remained effective. The fixture recommends one of two synthetic jobs based on the actual callback evidence. [Memory replay](../evals/memory_lifecycle.py)

## Reproduce from a checkout

Use the installed platform wheel and a PostgreSQL distribution with `initdb` and `pg_ctl`. Set `$pgBin` to that distribution's `bin` directory. The local runner creates a password-protected temporary loopback cluster and a disposable SQLite database. The first commands validate the labels, check the grader and run the full-text matrix offline. [Install the Python SDK](../README.md)

```powershell
python -m pip install "psycopg[binary]==3.2.13"
$pgBin = 'target/retrieval-pg17/bin'
python -I sdk/python/evals/evidence.py --check-fixture
python -I -m unittest discover -s sdk/python/tests -p test_evidence_evaluation.py -v
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --lexical-only --report target/evidence-evaluation/lexical.json
```

For the vector comparison, use PostgreSQL with pgvector available and download the pinned ONNX weights and tokenizer. For the external cohort, supply the saved originals at `target/retrieval-public-corpus.json`. `--blog-cache` reads the file offline and requires the exact frozen snapshot. Leave the flag out to run the primary replay only. [Encoder downloads and public snapshot capture](retrieval.md#public-search-replay)

```powershell
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --blog-cache target/retrieval-public-corpus.json --report target/evidence-evaluation/extended.json
python -I scripts/test-postgres.py --bin $pgBin --evaluate-evidence --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --blog-cache target/retrieval-public-corpus.json --max-bytes 8192 --report target/evidence-evaluation/extended-wide.json
```

Reports under `target/evidence-evaluation/` include provenance, source and passage ranks, actual context, citations, task IDs, timings and first-failure counts. Use distinct report paths for budgets and preserve the originating matrix when scoring saved hosted replies.

```powershell
python -I sdk/python/evals/evidence_hosted.py --matrix target/evidence-evaluation/report.json --replies target/evidence-evaluation/hosted-replies.json --report target/evidence-evaluation/hosted-score.json
```

The scorer reads the saved replies offline and verifies their matrix and fixture digests. Those inputs come from the original local matrix and the ignored desktop provider test. A new provider sample requires an explicitly configured desktop model, with `LUNIMA_EVAL_EVIDENCE` set to the originating matrix and `LUNIMA_EVAL_REPORT` pointing to a new reply file. The test makes four live calls when explicitly run with `cargo test --locked -p lunima-desktop assess_hosted_evidence -- --ignored`. [Desktop model evaluation settings](observability.md#slow-model-calls-and-rate-limits)
