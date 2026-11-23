"""Host-owned PostgreSQL passage index. An optional encoder enables pgvector cosine search."""

from __future__ import annotations

import hashlib
import importlib
import json
import math
import re
from collections.abc import Mapping, Sequence
from typing import Protocol

from .context import CollectionScope, Passage, RetrievalRequest
from .contracts import Conflict


class Encoder(Protocol):
    def __call__(self, texts: Sequence[str], *, query: bool) -> Sequence[Sequence[float]]: ...


def _terms(text: str) -> list[str]:
    """Index Han character bigrams and other Unicode words using the same query tokenizer."""
    terms: list[str] = []
    for i, part in enumerate(re.split(r"([\u3400-\u4dbf\u4e00-\u9fff]+)", text.casefold())):
        if i % 2:
            terms.extend(part[j : j + 2] for j in range(max(1, len(part) - 1)))
        else:
            terms.extend(re.findall(r"[^\W_]+", part))
    return terms


def _key(scope: CollectionScope) -> str:
    parts = (scope.tenant, scope.subject, scope.agent, scope.collection)
    if not all(isinstance(part, str) and part.strip() for part in parts):
        raise ValueError("index scope components must be nonempty")
    return json.dumps(parts, ensure_ascii=False, separators=(",", ":"))


def _vector(values: Sequence[float]) -> str:
    items = [float(value) for value in values]
    if not items or not all(math.isfinite(value) for value in items) or not any(items):
        raise ValueError("an embedding must contain finite values and have a nonzero norm")
    return json.dumps(items, separators=(",", ":"), allow_nan=False)


class PostgresPassages:
    """Replace a cited source atomically and query only current, authorized passages."""

    def __init__(self, dsn: str, *, encoder: Encoder | None = None, encoder_id: str = "") -> None:
        if (encoder is not None) != bool(encoder_id.strip()):
            raise ValueError("configure both encoder and its versioned encoder_id")
        self._dsn, self._encoder, self._encoder_id = dsn, encoder, encoder_id

    def _connect(self):
        try:
            driver = importlib.import_module("psycopg")
        except ModuleNotFoundError as error:
            raise ImportError("install the lunima[retrieval-postgres] extra") from error
        return driver.connect(self._dsn)

    def initialize(self) -> None:
        """Create index tables in the database selected by the host."""
        with self._connect() as db:
            # PostgreSQL's IF NOT EXISTS can race against another uncommitted CREATE TABLE.
            db.execute("SELECT pg_advisory_xact_lock(hashtextextended('lunima.document_index',0))")
            db.execute("""CREATE TABLE IF NOT EXISTS lunima_document_sources (
                scope text NOT NULL, source text NOT NULL, revision bigint NOT NULL,
                digest text NOT NULL, PRIMARY KEY(scope,source))""")
            db.execute("""CREATE TABLE IF NOT EXISTS lunima_document_passages (
                scope text NOT NULL, source text NOT NULL, location text NOT NULL, body text NOT NULL,
                lexemes tsvector NOT NULL, PRIMARY KEY(scope,source,location),
                FOREIGN KEY(scope,source) REFERENCES lunima_document_sources ON DELETE CASCADE)""")
            db.execute("""CREATE INDEX IF NOT EXISTS lunima_document_lexemes
                ON lunima_document_passages USING gin(lexemes)""")
            if self._encoder is not None:
                db.execute("""CREATE TABLE IF NOT EXISTS lunima_document_embeddings (
                    scope text NOT NULL, source text NOT NULL, location text NOT NULL,
                    encoder text NOT NULL, embedding vector NOT NULL,
                    PRIMARY KEY(scope,source,location,encoder),
                    FOREIGN KEY(scope,source,location) REFERENCES lunima_document_passages
                    ON DELETE CASCADE)""")

    def replace(
        self, scope: CollectionScope, source: str, revision: int, passages: Mapping[str, str]
    ) -> None:
        """Replace a whole source. An empty mapping forgets it while retaining the revision."""
        key = _key(scope)
        if (
            not source.strip()
            or revision < 1
            or any(not location.strip() or not body.strip() for location, body in passages.items())
        ):
            raise ValueError("provide a source, a positive revision and nonempty cited passages")
        rows = sorted(passages.items())
        digest = hashlib.sha256(json.dumps(rows, ensure_ascii=False).encode()).hexdigest()
        vectors = []
        if self._encoder is not None and rows:
            vectors = [_vector(v) for v in self._encoder([text for _, text in rows], query=False)]
            if len(vectors) != len(rows):
                raise ValueError("encoder returned a different number of embeddings")
        with self._connect() as db:
            changed = db.execute(
                """INSERT INTO lunima_document_sources(scope,source,revision,digest)
                VALUES(%s,%s,%s,%s) ON CONFLICT(scope,source) DO UPDATE SET
                revision=EXCLUDED.revision,digest=EXCLUDED.digest
                WHERE lunima_document_sources.revision<EXCLUDED.revision RETURNING revision""",
                (key, source, revision, digest),
            ).fetchone()
            if changed:
                db.execute(
                    "DELETE FROM lunima_document_passages WHERE scope=%s AND source=%s",
                    (key, source),
                )
                with db.cursor() as cur:
                    cur.executemany(
                        """INSERT INTO lunima_document_passages
                        (scope,source,location,body,lexemes)
                        VALUES (%s,%s,%s,%s,to_tsvector('simple',%s))""",
                        [(key, source, loc, body, " ".join(_terms(body))) for loc, body in rows],
                    )
            else:
                current = db.execute(
                    """SELECT revision,digest FROM lunima_document_sources
                    WHERE scope=%s AND source=%s""",
                    (key, source),
                ).fetchone()
                if current != (revision, digest):
                    raise Conflict("the document revision is stale or has conflicting content")
            if vectors:
                # A lexical-only installation can backfill an encoder using the same revision.
                with db.cursor() as cur:
                    cur.executemany(
                        """INSERT INTO lunima_document_embeddings
                        (scope,source,location,encoder,embedding) VALUES(%s,%s,%s,%s,%s::vector)
                        ON CONFLICT(scope,source,location,encoder) DO NOTHING""",
                        [
                            (key, source, loc, self._encoder_id, vec)
                            for (loc, _), vec in zip(rows, vectors, strict=True)
                        ],
                    )

    def lexical(self, request: RetrievalRequest) -> list[Passage]:
        return self._search(request, vector=False)

    def vector(self, request: RetrievalRequest) -> list[Passage]:
        return self._search(request, vector=True)

    def _search(self, request: RetrievalRequest, *, vector: bool) -> list[Passage]:
        if not 1 <= request.limit <= 100:
            raise ValueError("retrieval limit must be between 1 and 100")
        authorized = (
            CollectionScope.for_context(request.context, name) for name in request.collections
        )
        scopes = {_key(scope): scope for scope in authorized}
        if not scopes or not request.query.strip():
            return []
        columns = """SELECT p.scope,p.source,p.location,s.revision,p.body
            FROM lunima_document_passages p JOIN lunima_document_sources s USING(scope,source)"""
        params: tuple[object, ...]
        if vector:
            if self._encoder is None:
                raise ValueError("an encoder must be configured for vector retrieval")
            (embedding,) = self._encoder([request.query], query=True)
            sql = (
                columns
                + """ JOIN lunima_document_embeddings e USING(scope,source,location)
                WHERE p.scope=ANY(%s::text[]) AND e.encoder=%s
                ORDER BY e.embedding <=> %s::vector,p.scope,p.source,p.location LIMIT %s"""
            )
            params = (list(scopes), self._encoder_id, _vector(embedding), request.limit)
        else:
            terms = list(dict.fromkeys(_terms(request.query)))[:128]
            if not terms:
                return []
            sql = (
                columns
                + """ CROSS JOIN to_tsquery('simple',%s) q
                WHERE p.scope=ANY(%s::text[]) AND p.lexemes @@ q
                ORDER BY ts_rank_cd(p.lexemes,q) DESC,p.scope,p.source,p.location LIMIT %s"""
            )
            params = (" | ".join(terms), list(scopes), request.limit)
        with self._connect() as db:
            return [
                Passage(scopes[key], src, loc, rev, text)
                for key, src, loc, rev, text in db.execute(sql, params)
            ]
