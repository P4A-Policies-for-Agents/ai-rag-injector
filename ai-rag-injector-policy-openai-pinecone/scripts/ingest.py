#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
"""Ingest test documents into a Pinecone index for the AI RAG Injector
(OpenAI-compatible embedder + Pinecone) policy.

The injector is QUERY-ONLY: it never writes to Pinecone. This script stands in
for your real ingestion pipeline — it embeds each document with the SAME
OpenAI-compatible endpoint + model + dimension the policy is configured with,
then upserts the vectors with a `namespace` metadata field (plus text, source,
and any metadata fields you filter on).

Provision the index first with ./setup-store.sh (which prints the index host),
then run this. Re-running is idempotent per vector id (upsert overwrites).

NOTE ON `namespace`: this policy filters on a METADATA field literally named
`namespace` (not Pinecone's native namespace query parameter), keeping the
config shape identical across the Qdrant/Pinecone/Azure siblings. So the value
is written into each vector's metadata.

Corpus format (JSON array of objects); only `text` is required:
    [
      {"id": "doc-1", "text": "...", "source": "a.md",
       "tenant": "acme", "lang": "en", "status": "published"},
      ...
    ]
Any keys other than `id`/`text` become metadata fields verbatim. `namespace`
is added automatically from --namespace (a per-doc `namespace` key overrides).

Usage (real OpenAI + Pinecone serverless):
    OPENAI_API_KEY=sk-... PINECONE_API_KEY=... \
    python3 ingest.py \
      --index-host https://ai-rag-injector-xxxx.svc.aped-4627-b74a.pinecone.io \
      --embed-base-url https://api.openai.com/v1 \
      --model text-embedding-3-small --dimension 1536 \
      --namespace docs-prod \
      --corpus sample-docs.json

Only the Python stdlib is used — no pip install required.
"""
import argparse
import json
import os
import sys
import urllib.error
import urllib.request

HERE = os.path.dirname(os.path.abspath(__file__))
RESERVED = {"id", "text"}


def http_json(url, payload, headers, timeout):
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers=headers, method="POST")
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
    p = argparse.ArgumentParser(description="Ingest test docs into Pinecone for the RAG injector.")
    p.add_argument("--index-host", default=os.environ.get("PINECONE_INDEX_HOST", ""),
                   help="per-index data-plane host URL (from setup-store.sh / console)")
    p.add_argument("--namespace", default=os.environ.get("NAMESPACE", "docs-prod"),
                   help="namespace metadata value the policy filters on (must match policy config)")
    p.add_argument("--corpus", default=os.path.join(HERE, "sample-docs.json"),
                   help="path to a JSON corpus (default: bundled sample-docs.json)")
    p.add_argument("--embed-base-url", default=os.environ.get("EMBED_BASE_URL", "https://api.openai.com/v1"),
                   help="OpenAI-compatible base URL (no /embeddings suffix)")
    p.add_argument("--model", default=os.environ.get("EMBED_MODEL", "text-embedding-3-small"))
    p.add_argument("--dimension", type=int, default=int(os.environ.get("DIMENSION", "1536")),
                   help="vector size; MUST equal index dimension and policy embedder.dimension")
    p.add_argument("--auth-header", default=os.environ.get("EMBED_AUTH_HEADER", "Authorization"))
    p.add_argument("--auth-scheme", default=os.environ.get("EMBED_AUTH_SCHEME", "Bearer"),
                   help='empty string for raw-key endpoints (e.g. Azure OpenAI api-key)')
    p.add_argument("--text-field", default=os.environ.get("TEXT_FIELD", "text"),
                   help="metadata field the policy reads chunk text from (policy textField)")
    p.add_argument("--timeout", type=float, default=float(os.environ.get("TIMEOUT", "30")))
    args = p.parse_args()

    if not args.index_host:
        sys.exit("ERROR: --index-host (or PINECONE_INDEX_HOST) is required — run setup-store.sh first.")

    embed_key = os.environ.get("OPENAI_API_KEY") or os.environ.get("EMBED_API_KEY", "")
    pinecone_key = os.environ.get("PINECONE_API_KEY", "")
    if not pinecone_key:
        sys.exit("ERROR: PINECONE_API_KEY is required.")

    with open(args.corpus, encoding="utf-8") as fh:
        docs = json.load(fh)
    if not isinstance(docs, list) or not docs:
        sys.exit(f"ERROR: {args.corpus} must be a non-empty JSON array")

    print(f"==> Embedding {len(docs)} docs via {args.embed_base_url} "
          f"({args.model}, dim {args.dimension})")
    vectors = []
    for i, doc in enumerate(docs):
        if "text" not in doc:
            sys.exit(f"ERROR: doc #{i} has no 'text' field")
        meta = {k: v for k, v in doc.items() if k not in RESERVED}
        meta.setdefault("namespace", args.namespace)
        meta[args.text_field] = doc["text"]
        vectors.append({
            "id": str(doc.get("id", i + 1)),
            "values": embed(doc["text"], args, embed_key),
            "metadata": meta,
        })
        print(f"    [{i + 1}/{len(docs)}] {doc.get('id', i + 1)}")

    headers = {
        "Api-Key": pinecone_key,
        "X-Pinecone-API-Version": "2025-01",
        "Content-Type": "application/json",
    }
    url = args.index_host.rstrip("/") + "/vectors/upsert"
    print(f"==> Upserting {len(vectors)} vectors into {args.index_host} "
          f"(namespace metadata {args.namespace})")
    http_json(url, {"vectors": vectors}, headers, args.timeout)
    print("==> Done. Send a chat request through the gateway and look for x-rag-injected: true.")


if __name__ == "__main__":
    main()
