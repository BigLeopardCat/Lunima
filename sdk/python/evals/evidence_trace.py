"""Trace passage retrieval, context admission and extractive answers through the installed SDK."""

from __future__ import annotations

import asyncio
import inspect
import json
import re
import unicodedata
from collections import Counter, defaultdict
from dataclasses import replace
from time import perf_counter
from uuid import uuid4

from lunima import CollectionScope, Context, ContextPolicy, Decision, Grant, Passage, Runtime


def rewrite_query(question):
    """Extract keyword phrases using fixed question frames, without consulting the index."""
    text = unicodedata.normalize("NFKC", question).strip()
    text = re.sub(
        r"请问(?:一下)?|我想(?:问一下|知道)|(?:麻烦|请)(?:介绍|解释)一下|"
        r"为什么|怎么(?:样)?|如何|是什么|什么|哪些|是否|能否|的时候|还是|[吗呢的]",
        " ",
        text,
    )
    parts = re.findall(
        r"[A-Za-z_][A-Za-z_0-9]*(?:[./-][A-Za-z_0-9]+)*|[-+]?\d+(?:\.\d+)*|[\u3400-\u9fff]+",
        text,
    )
    skip = {"我", "您好", "你好", "what", "why", "how", "which", "is", "the", "a", "please"}
    return (
        " ".join(dict.fromkeys(part for part in parts if part.casefold() not in skip)) or question
    )


def _words(text):
    words = set()
    for part in re.findall(r"[\u3400-\u9fff]+|[a-z0-9_]+", text.casefold()):
        if "\u3400" <= part[0] <= "\u9fff":
            words.update(part[i : i + 2] for i in range(max(1, len(part) - 1)))
        else:
            words.add(part)
    return words - {
        "怎么",
        "什么",
        "可以",
        "是否",
        "如何",
        "一个",
        "the",
        "is",
        "of",
        "to",
        "a",
        "what",
    }


def extractive_answer(question, passages):
    """Pick one visible sentence by query-term coverage, breaking ties by retrieval order."""
    terms = _words(rewrite_query(question))
    best_overlap = 0
    answer = {"answer": None, "citation": None}
    for passage in passages:
        for sentence in re.split(r"(?<=[。？！?!])|(?<=\.)\s+|\n+", passage["text"]):
            quote = sentence.strip()
            overlap = len(terms & _words(quote))
            if overlap > best_overlap and overlap / max(len(terms), 1) >= 0.2:
                best_overlap = overlap
                citation = {key: passage[key] for key in ("source", "location", "revision")}
                answer = {"answer": quote, "citation": {**citation, "quote": quote}}
    return answer


async def _invoke(trace, stage, callback, *args):
    try:
        value = await asyncio.to_thread(callback, *args)
        return await value if inspect.isawaitable(value) else value
    except Exception as error:
        trace["error"] = {"stage": stage, "type": type(error).__name__}
        raise


def _accept_json(_snapshot, candidate):
    # Let the host deliver an answer without a tool call. Quality is judged after delivery.
    json.loads(candidate)


async def _run(
    cases, *, database, method, rewrite, answerer, max_bytes, max_passages, context, grant=True
):
    traces = {}

    async def retrieve(request):
        trace = traces[request.context.conversation]
        query = (
            await _invoke(trace, "rewrite", rewrite, request.query) if rewrite else request.query
        )
        if not isinstance(query, str) or not query.strip():
            raise ValueError("the query rewriter must return nonempty text")
        trace["retrieval_query"] = query
        scopes = {CollectionScope.for_context(request.context, c) for c in request.collections}
        trace["retrieval_calls"] += 1
        start = perf_counter()
        try:
            results = list(
                await _invoke(trace, "retrieval_error", method, replace(request, query=query))
            )
        finally:
            trace["retrieval_ms"] = round((perf_counter() - start) * 1000, 3)
        for hit in results:
            if hit.scope not in scopes:
                # A faulty retriever can return another subject's data. Keep it out of the report.
                trace["ranked"].append({"authorized": False})
                continue
            trace["ranked"].append(
                {
                    "collection": hit.scope.collection,
                    "source": hit.source,
                    "location": hit.location,
                    "revision": hit.revision,
                    "text": hit.text,
                }
            )
        return results

    async def model(task):
        trace = traces[task["context"]["conversation"]]
        trace["model_calls"] += 1
        trace["model_task"] = task["id"]
        trace["admitted"] = [dict(item) for item in task["context_items"]]
        # The answerer only sees the question and the model's actual, budgeted evidence.
        reply = await _invoke(
            trace,
            "answer_error",
            answerer,
            task["goal"],
            [dict(item) for item in trace["admitted"]],
        )
        return Decision.complete(json.dumps(reply, ensure_ascii=False, allow_nan=False))

    policy = ContextPolicy(
        retriever=retrieve, max_bytes=max_bytes, max_passages=max_passages, history_turns=0
    )
    rows = []
    async with Runtime(
        **database, model=model, tools={}, completion=_accept_json, context_policy=policy, workers=1
    ) as runtime:
        for case in cases:
            task_context = replace(context, conversation=str(uuid4()))
            trace = {
                "retrieval_calls": 0,
                "retrieval_query": None,
                "retrieval_ms": None,
                "ranked": [],
                "admitted": [],
                "model_calls": 0,
            }
            traces[task_context.conversation] = trace
            grants = [Grant("context.retrieve", case["collection"])] if grant else []
            task = await runtime.submit(task_context, case["query"], grants=grants)
            final = await task.wait(timeout=60)
            if final["state"] != "completed" and "error" not in trace:
                raise RuntimeError(f"evidence task {task.id} failed: {final.get('problem')}")
            observed_task = trace.pop("model_task", None)
            if final["state"] == "completed" and (
                observed_task != task.id or trace["model_calls"] != 1
            ):
                raise AssertionError("expected one model callback for the task that delivered")
            rows.append(
                {
                    **{key: case[key] for key in ("id", "collection", "split", "query")},
                    "task": task.id,
                    "state": final["state"],
                    "dispatched": trace["retrieval_calls"] > 0,
                    **trace,
                    "response": json.loads(final["artifact"]) if final["artifact"] else None,
                }
            )
            del traces[task_context.conversation]
    return rows


def _gold(case, documents):
    labels = []
    for label in case["gold"]:
        source = documents[(case["collection"], label["source"])]
        body = source["passages"][label["location"]]
        if not label["anchors"] or any(
            not anchor.strip() or anchor not in body for anchor in label["anchors"]
        ):
            raise ValueError(f"missing evidence anchor in {case['id']} at {label['location']}")
        labels.append({**label, "revision": source["revision"], "text": body})
    return labels


def _identity(item):
    return item.get("source"), item.get("location"), item.get("revision")


def _score(row, labels):
    def matching(item):
        return [
            label
            for label in labels
            if _identity(item) == _identity(label)
            and item.get("collection") == row["collection"]
            and item.get("text") == label["text"]
        ]

    rank = next((i for i, item in enumerate(row["ranked"], 1) if matching(item)), None)
    admitted = any(matching(item) for item in row["admitted"])
    response = row["response"]
    abstained = response == {"answer": None, "citation": None}
    response = response if isinstance(response, dict) else {}
    citation = response.get("citation")
    cited = citation is not None
    citation = citation if isinstance(citation, dict) else {}
    quote = citation.get("quote")
    visible = [
        item
        for item in row["admitted"]
        if type(citation.get("revision")) is int
        and _identity(citation) == _identity(item)
        and isinstance(quote, str)
        and quote.strip()
        and quote in item["text"]
    ]
    extractive = bool(visible) and response.get("answer") == quote
    supported = extractive and any(
        all(anchor in quote for anchor in label["anchors"])
        for item in visible
        for label in matching(item)
    )
    if row.get("error"):
        failure = row["error"]["stage"]
    elif not labels:
        failure = None if abstained else "should_abstain"
    elif not row["dispatched"]:
        failure = "dispatch"
    elif rank is None:
        failure = "ranking"
    elif not admitted:
        failure = "context_admission"
    elif abstained or not response.get("answer"):
        failure = "answer"
    elif not visible:
        failure = "citation"
    elif not supported:
        failure = "answer_support"
    else:
        failure = None
    return {
        "answerable": bool(labels),
        "gold_rank": rank,
        "gold_admitted": admitted,
        "citation_supplied": cited,
        "quote_visible": bool(visible),
        "extractive": extractive,
        "supported": supported,
        "abstained": abstained,
        "first_failure": failure,
    }


def _rate(numerator, denominator):
    return {
        "numerator": numerator,
        "denominator": denominator,
        "rate": round(numerator / denominator, 4) if denominator else None,
    }


def summarize(rows):
    groups = defaultdict(list)
    for row in rows:
        for collection, split in (
            (row["collection"], row["split"]),
            ("all", row["split"]),
            ("all", "all"),
        ):
            groups[(collection, split, row["method"], row["query_mode"])].append(row)
    summaries = []
    for (collection, split, method, mode), batch in sorted(groups.items()):
        scores = [row["score"] for row in batch]
        answerable = sum(s["answerable"] for s in scores)
        supported = sum(s["supported"] for s in scores)
        summaries.append(
            {
                "collection": collection,
                "split": split,
                "method": method,
                "query_mode": mode,
                "cases": len(scores),
                "dispatched": sum(row["dispatched"] for row in batch),
                "rewritten": sum(
                    row["dispatched"] and row["query"] != row["retrieval_query"] for row in batch
                ),
                "hit_at_3": _rate(sum(s["gold_rank"] in (1, 2, 3) for s in scores), answerable),
                "gold_admitted": _rate(sum(s["gold_admitted"] for s in scores), answerable),
                "supported_answers": _rate(supported, answerable),
                "citation_accuracy": _rate(supported, sum(s["citation_supplied"] for s in scores)),
                "correct_abstentions": _rate(
                    sum(not s["answerable"] and s["abstained"] for s in scores),
                    len(scores) - answerable,
                ),
                "first_failures": dict(
                    Counter(s["first_failure"] for s in scores if s["first_failure"])
                ),
            }
        )
    return summaries


async def evaluate_cases(
    cases,
    sources,
    *,
    methods,
    database,
    max_bytes=4096,
    max_passages=5,
    answerer=None,
    rewriter=None,
    context=None,
):
    """Evaluate the same questions, grants, evidence budget and answerer in every variant."""
    if not methods or not cases:
        raise ValueError("the retrieval matrix needs questions and a retrieval method")
    if max_passages < 3:
        raise ValueError("the retrieval matrix needs at least three candidates for hit_at_3")
    context = context or Context("evidence-evaluation", "reader", "replay", "agent")
    documents = {(source["collection"], source["source"]): source for source in sources}
    labels = {case["id"]: _gold(case, documents) for case in cases}
    if len(labels) != len(cases) or len(documents) != len(sources):
        raise ValueError("case IDs and source URLs within a collection must be unique")
    rows = []
    for name, method in methods.items():
        for mode, rewrite in (("raw", None), ("rewrite", rewriter or rewrite_query)):
            batch = await _run(
                cases,
                database=database,
                method=method,
                rewrite=rewrite,
                answerer=answerer or extractive_answer,
                max_bytes=max_bytes,
                max_passages=max_passages,
                context=context,
            )
            for row in batch:
                gold = labels[row["id"]]
                row.update(
                    method=name,
                    query_mode=mode,
                    expected=[{k: v for k, v in label.items() if k != "text"} for label in gold],
                    score=_score(row, gold),
                )
            rows.extend(batch)
    return {
        "max_bytes": max_bytes,
        "max_passages": max_passages,
        "rows": rows,
        "summary": summarize(rows),
        "controls": await _controls(database),
    }


async def _controls(database):
    """Inject isolated failures to verify the stage labels and authorized model input."""
    source, location = "fixture:storage", "duration"
    body = "This guide describes storage. The storage limit is 7 days."
    case = {
        "id": "stage-control",
        "split": "control",
        "collection": "manual",
        "query": "What is the storage limit?",
    }
    label = {
        "source": source,
        "location": location,
        "revision": 1,
        "text": body,
        "anchors": ["7 days"],
    }
    context = Context("evidence-controls", "fixture", "replay", "agent")
    scope = CollectionScope.for_context(context, "manual")
    good = Passage(scope, source, location, 1, body)
    other = replace(good, location="packaging", text="Keep boxes dry.")
    denied = replace(good, scope=replace(scope, subject="other-user"))

    def unhelpful(question, passages):
        quote = "This guide describes storage."
        return {
            "answer": quote,
            "citation": {"source": source, "location": location, "revision": 1, "quote": quote},
        }

    def stale(question, passages):
        response = extractive_answer(question, passages)
        response["citation"]["revision"] += 1
        return response

    specs = [
        ("supported", True, [good], 2048, extractive_answer, [label], None),
        ("no_grant", False, [good], 2048, extractive_answer, [label], "dispatch"),
        ("unrelated_candidates", True, [other], 2048, extractive_answer, [label], "ranking"),
        ("small_budget", True, [good], 25, extractive_answer, [label], "context_admission"),
        ("wrong_revision", True, [good], 2048, stale, [label], "citation"),
        ("on_topic_wrong_fact", True, [good], 2048, unhelpful, [label], "answer_support"),
        ("foreign_subject", True, [denied], 2048, extractive_answer, [], None),
        ("unsupported_answer", True, [good], 2048, unhelpful, [], "should_abstain"),
    ]
    controls = {}
    for name, grant, hits, budget, answerer, labels, expected in specs:
        (row,) = await _run(
            [case],
            database=database,
            method=lambda request: hits,
            rewrite=None,
            answerer=answerer,
            max_bytes=budget,
            max_passages=3,
            context=context,
            grant=grant,
        )
        score = _score(row, labels)
        if score["first_failure"] != expected or row["retrieval_calls"] != int(grant):
            raise AssertionError(f"{name} control did not isolate the intended stage: {score}")
        if name == "foreign_subject" and (
            row["admitted"] or row["ranked"] != [{"authorized": False}]
        ):
            raise AssertionError("a foreign passage was exposed")
        row.update(expected_stage=expected, score=score)
        controls[name] = row
    return controls
