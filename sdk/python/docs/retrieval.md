# Cited context and document retrieval

English · [简体中文](retrieval.zh-CN.md)

Pass a `ContextPolicy` to `Runtime` to assemble evidence for each Python model callback. The model receives `task["context_items"]`. Every item has a kind, a source, a location within that source, a revision and text. The host decides which collections, memory topics and conversations a task can read. A SQLite-backed runtime can use any host retriever, including a separate PostgreSQL document index.

| Task grant | Evidence and scope |
| --- | --- |
| `Grant("memory.recall", topic)` | Current Core memory for this tenant, subject, agent and exact topic, including the source task and conversation. |
| `Grant.memory_topic(topic, scope="conversation")` | Facts belonging to this tenant, subject, agent and current conversation. The authenticated context determines the conversation ID. |
| `Grant("context.retrieve", collection)` | Passages returned by the host retriever for this tenant, subject, agent and exact collection. |
| `Grant("context.history", ctx.conversation)` | Previous visible goals and artifacts of this conversation, with task IDs and goal versions. The current turn is excluded. |

```python
from lunima import ContextPolicy, Grant, Runtime
from lunima.retrieval import PostgresPassages

index = PostgresPassages(document_database_url)
index.initialize()
policy = ContextPolicy(retriever=index.lexical, max_bytes=8192, max_passages=5, history_turns=2)
async with Runtime(
    sqlite=task_database_path, model=model, tools=tools, context_policy=policy
) as rt:
    task = await rt.submit(ctx, question, grants=[Grant("context.retrieve", "manual")])
```

The retriever may be synchronous or asynchronous. It receives a `RetrievalRequest` carrying the authenticated context, the granted collections, the current goal and a passage limit. Apply all four fields of `CollectionScope` in the query before ranking. The SDK also discards results that arrive with a different scope. Treat passage text as evidence from the cited source when constructing the model prompt. A task with no collection grant makes zero retrieval calls.

The policy adds memory first, then ranked passages, then recent conversation history. The byte limit covers the compact UTF-8 JSON evidence array, including metadata and delimiters. Whole items that exceed the remaining budget are skipped. The host sets the provider's token limit separately for instructions, tools, current task state and evidence. A context policy replaces the legacy raw memory list only in the model callback. The host can still inspect the original durable task snapshot.

## Correct and forget

Use the same `scope="conversation"` argument on `change_memory`, `memory_revision`, and `memories` when a fact belongs to one chat. The default scope is `"subject"`, which preserves existing records and command receipts. Each scope tracks its own revisions for the same topic and key.

Use `Runtime.change_memory(ctx, source_task=..., topic=..., key=..., expected_revision=..., value=...)` to correct a confirmed memory. Set `value=None` to forget it. The next model decision reads the current Core revision. The document index contains only documents explicitly ingested by the host. Forgetting a memory leaves its revision marker in Core so an older write cannot restore it. Historical conversation records have a separate grant and retention policy. An already submitted model request uses the snapshot it received.

For documents, replace the entire source with its new revision. Locations can be Markdown sections, page numbers, cell ranges or character offsets.

```python
from lunima import CollectionScope

scope = CollectionScope.for_context(ctx, "manual")
index.replace(scope, "manual.md", 1, {"§3": "Requests expire after five days."})
index.replace(scope, "manual.md", 2, {"§3": "Requests expire after seven days."})
index.replace(scope, "manual.md", 3, {})
```

Each replacement atomically updates the text and the associated embeddings. A retry with identical content and revision is idempotent. A conflicting write or an earlier revision raises `Conflict`. Forgetting removes the source's searchable text and vectors and retains its last revision and content digest. Independent backups follow the host's retention policy.

## PostgreSQL options

Install the SDK's `retrieval-postgres` extra to use `PostgresPassages`. The default full-text query uses a PostgreSQL GIN index, Unicode word tokens, Han character bigrams, and `ts_rank_cd`. To enable cosine search, provision `CREATE EXTENSION vector` in the document database, then pass a batched encoder and a versioned `encoder_id` when constructing the index. Use `index.vector` as the retriever. Each encoder takes a sequence of texts and the keyword argument `query`, and returns one embedding per text in input order. Search compares only rows with that encoder ID. Calling `replace` again with the original source revision can backfill a new encoder. These examples use exact vector distances over the permitted rows. [PostgreSQL full-text search](https://www.postgresql.org/docs/current/textsearch.html) · [pgvector querying](https://github.com/pgvector/pgvector#querying)

## Public search replay

The blog host replayed six operator-written questions against its deployed support router and its public search API. The router dispatched **0/6** original questions. Direct public search retrieved the relevant article first for **1/6** original questions and **6/6** operator-provided keyword queries. Article 129 already ranked first for the original public search, even though the support router skipped it. [Case definitions](../evals/retrieval_cases.json) · [Public article 129](https://saudade.site/article/129)

We indexed the full Markdown of the six expected articles in PostgreSQL 17.12 with pgvector 0.8.7. Both methods searched the same 26 passages with the unchanged questions. Each passage includes the article title and a window of up to 400 body characters with 80 characters of overlap. The document rank is the rank of its best passage after deduplication. The vector encoder was the public Chinese BGE small v1.5 model, quantized ONNX on CPU with normalized CLS pooling and its retrieval query prefix. [Model card](https://huggingface.co/BAAI/bge-small-zh-v1.5) · [Pinned ONNX distribution](https://huggingface.co/Xenova/bge-small-zh-v1.5/tree/75c43b069aac4d136ba6bc1122f995fedcfd2781)

| Expected article | Original public API rank on page 1 | Local full-text rank | Local vector rank |
| --- | ---: | ---: | ---: |
| 127 | No hit | 1 | 1 |
| 128 | No hit | 1 | 2 |
| 129 | 1 | 2 | 2 |
| 130 | No hit | 1 | 1 |
| 131 | No hit | 1 | 1 |
| 132 | No hit | 1 | 1 |

Full-text and vector retrieval both put the expected article in the top three for all six questions. Full-text top-one hits were **5/6** (MRR 0.9167), and vector top-one hits were **4/6** (MRR 0.8333). These six related articles form a closed corpus. The live site's corpus and ranking differ. These operator cases provide regression coverage for observed misses. Choosing a production retriever also requires broader candidates and independently labeled questions.

To replay from the repository root, install the current platform wheel and the evaluation dependencies in the final virtual environment. Set `LUNIMA_RETRIEVAL_TEST_URL` to a disposable PostgreSQL database with pgvector installed and enabled. These PowerShell commands save the pinned public model and corpus under `target`.

```powershell
python -m pip install "psycopg[binary]>=3.2,<4" onnxruntime==1.23.2 tokenizers==0.21.4 numpy==2.2.6
$revision = "75c43b069aac4d136ba6bc1122f995fedcfd2781"
$files = "https://huggingface.co/Xenova/bge-small-zh-v1.5/resolve/$revision"
New-Item -ItemType Directory -Force target | Out-Null
curl.exe -fLsS "$files/onnx/model_quantized.onnx" -o target/retrieval-bge-zh-quantized.onnx
curl.exe -fLsS "$files/tokenizer.json" -o target/retrieval-bge-zh-tokenizer.json
python sdk/python/evals/retrieval.py --onnx target/retrieval-bge-zh-quantized.onnx --tokenizer target/retrieval-bge-zh-tokenizer.json --cache target/retrieval-public-corpus.json --report target/retrieval-acceptance.json
python -m unittest discover -s sdk/python/tests -p test_retrieval.py -v
```

The report records both rankings, the router baseline, the software versions and the model and corpus digests. A cached corpus supports offline replays. Changed articles require `--allow-corpus-change` to produce a report with a new digest. The task memory tests use SQLite by default, or PostgreSQL with `LUNIMA_TEST_DATABASE_URL`. Point `LUNIMA_FTS_TEST_URL` at a second disposable PostgreSQL database without the vector extension to test standalone full-text indexing.

The cited-evidence replay uses the saved snapshot for a separate eight-question external cohort. It compares passage ranking, context admission, answer support, and abstention, with an independent baseline from the deployed worker. [Evaluation results and commands](evidence.md)
