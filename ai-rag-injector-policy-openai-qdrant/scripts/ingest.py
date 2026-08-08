#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
"""Ingest test documents into a Qdrant collection for the AI RAG Injector
(OpenAI-compatible embedder + Qdrant) policy.

The injector is QUERY-ONLY: it never writes to Qdrant. This script stands in
for your real ingestion pipeline — it embeds each document with the SAME
OpenAI-compatible endpoint + model + dimension the policy is configured with,
then upserts the vectors with a `namespace` payload field (plus text, source,
and any metadata fields you filter on).

Provision the collection + payload indexes first with ./setup-store.sh, then
run this. Re-running is idempotent per document id (Qdrant upsert overwrites).

Corpus format (JSON array of objects); only `text` is required:
    [
      {"id": "doc-1", "text": "...", "source": "a.md",
       "tenant": "acme", "lang": "en", "status": "published"},
      ...
    ]
Any keys other than `id`/`text` become Qdrant payload fields verbatim, so you
can carry whatever you filter on. `namespace` is added automatically from
--namespace (a per-doc `namespace` key overrides it).

Qdrant point ids must be an unsigned integer or a UUID. Integer and valid-UUID
`id`s pass through unchanged; any other string `id` is mapped to a deterministic
UUIDv5 (so re-ingesting the same id overwrites rather than duplicates), and the
original string is preserved in the payload as `doc_id`.

Usage (real OpenAI + Qdrant Cloud):
    OPENAI_API_KEY=sk-... QDRANT_API_KEY=... \
    python3 ingest.py \
      --qdrant-url https://<cluster>.<region>.aws.cloud.qdrant.io:6333 \
      --collection ai-rag-injector \
      --embed-base-url https://api.openai.com/v1 \
      --model text-embedding-3-small --dimension 1536 \
      --namespace docs-prod \
      --corpus sample-docs.json

Usage (bundled sample, defaults):
    OPENAI_API_KEY=sk-... QDRANT_API_KEY=... python3 ingest.py \
      --qdrant-url https://<cluster>...:6333 --namespace docs-prod

Only the Python stdlib is used — no pip install required.
"""
import argparse
import json
import os
import sys
import urllib.error
import urllib.request
import uuid

HERE = os.path.dirname(os.path.abspath(__file__))
RESERVED = {"id", "text"}
# Stable namespace for deriving UUIDv5 point ids from arbitrary string ids.
POINT_ID_NS = uuid.UUID("6ba7b811-9dad-11d1-80b4-00c04fd430c8")  # RFC 4122 URL namespace


def point_id(raw):
    """Qdrant point ids must be an unsigned int or a UUID. Pass ints and valid
    UUID strings through untouched; map any other string to a deterministic
    UUIDv5 so re-ingesting the same doc id overwrites (idempotent) rather than
    creating a duplicate. The original id is preserved in the payload as
    `doc_id`."""
    if isinstance(raw, int):
        return raw
    s = str(raw)
    try:
        return str(uuid.UUID(s))
    except ValueError:
        return str(uuid.uuid5(POINT_ID_NS, s))


def http_json(url, payload, headers, timeout, method="POST"):
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            return json.loads(resp.read().decode("utf-8"))
    except urllib.error.HTTPError as e:
        body = e.read().decode("utf-8", "replace")
        sys.exit(f"ERROR {e.code} from {url}\n{body}")
    except urllib.error.URLError as e:
        sys.exit(f"ERROR reaching {url}: {e.reason}")


def embed(text, args, api_key):
    """Embed one string via an OpenAI-compatible /embeddings endpoint."""
    headers = {"Content-Type": "application/json"}
    if api_key:
        scheme = args.auth_scheme.strip()
        headers[args.auth_header] = f"{scheme} {api_key}".strip() if scheme else api_key
    payload = {"model": args.model, "input": text}
    if args.dimension:
        payload["dimensions"] = args.dimension
    body = http_json(args.embed_base_url.rstrip("/") + "/embeddings",
                     payload, headers, args.timeout)
    vec = body["data"][0]["embedding"]
    if args.dimension and len(vec) != args.dimension:
        sys.exit(f"ERROR: embedder returned dim {len(vec)}, expected {args.dimension}")
    return vec


def main():
    p = argparse.ArgumentParser(description="Ingest test docs into Qdrant for the RAG injector.")
    p.add_argument("--qdrant-url", default=os.environ.get("QDRANT_URL", "http://localhost:6333"))
    p.add_argument("--collection", default=os.environ.get("COLLECTION", "ai-rag-injector"))
    p.add_argument("--namespace", default=os.environ.get("NAMESPACE", "docs-prod"),
                   help="namespace payload value the policy filters on (must match policy config)")
    p.add_argument("--corpus", default=os.path.join(HERE, "sample-docs.json"),
                   help="path to a JSON corpus (default: bundled sample-docs.json)")
    p.add_argument("--embed-base-url", default=os.environ.get("EMBED_BASE_URL", "https://api.openai.com/v1"),
                   help="OpenAI-compatible base URL (no /embeddings suffix)")
    p.add_argument("--model", default=os.environ.get("EMBED_MODEL", "text-embedding-3-small"))
    p.add_argument("--dimension", type=int, default=int(os.environ.get("DIMENSION", "1536")),
                   help="vector size; MUST equal collection size and policy embedder.dimension")
    p.add_argument("--auth-header", default=os.environ.get("EMBED_AUTH_HEADER", "Authorization"))
    p.add_argument("--auth-scheme", default=os.environ.get("EMBED_AUTH_SCHEME", "Bearer"),
                   help='empty string for raw-key endpoints (e.g. Azure OpenAI api-key)')
    p.add_argument("--text-field", default=os.environ.get("TEXT_FIELD", "text"),
                   help="payload field the policy reads chunk text from (policy textField)")
    p.add_argument("--timeout", type=float, default=float(os.environ.get("TIMEOUT", "30")))
    args = p.parse_args()

    embed_key = os.environ.get("OPENAI_API_KEY") or os.environ.get("EMBED_API_KEY", "")
    qdrant_key = os.environ.get("QDRANT_API_KEY", "")

    with open(args.corpus, encoding="utf-8") as fh:
        docs = json.load(fh)
    if not isinstance(docs, list) or not docs:
        sys.exit(f"ERROR: {args.corpus} must be a non-empty JSON array")

    print(f"==> Embedding {len(docs)} docs via {args.embed_base_url} "
          f"({args.model}, dim {args.dimension})")
    points = []
    for i, doc in enumerate(docs):
        if "text" not in doc:
            sys.exit(f"ERROR: doc #{i} has no 'text' field")
        raw_id = doc.get("id", i + 1)
        payload = {k: v for k, v in doc.items() if k not in RESERVED}
        payload.setdefault("namespace", args.namespace)
        payload[args.text_field] = doc["text"]
        # Preserve the human-readable id — Qdrant only accepts int/UUID ids, so
        # point_id() may rewrite a string id to a deterministic UUID.
        payload.setdefault("doc_id", str(raw_id))
        points.append({
            "id": point_id(raw_id),
            "vector": embed(doc["text"], args, embed_key),
            "payload": payload,
        })
        print(f"    [{i + 1}/{len(docs)}] {raw_id}")

    qdrant_headers = {"Content-Type": "application/json"}
    if qdrant_key:
        qdrant_headers["api-key"] = qdrant_key
    url = f"{args.qdrant_url.rstrip('/')}/collections/{args.collection}/points?wait=true"
    print(f"==> Upserting {len(points)} points into {args.collection} "
          f"(namespace {args.namespace})")
    # Qdrant upsert is PUT; POST on this path is the batch update-vectors API
    # (which expects an `ids` field and reports a misleading parse error).
    http_json(url, {"points": points}, qdrant_headers, args.timeout, method="PUT")
    print("==> Done. Send a chat request through the gateway and look for x-rag-injected: true.")


if __name__ == "__main__":
    main()
