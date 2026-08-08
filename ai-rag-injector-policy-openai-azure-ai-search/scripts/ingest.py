#!/usr/bin/env python3
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
"""Ingest test documents into an Azure AI Search index for the AI RAG Injector
(OpenAI-compatible embedder + Azure AI Search) policy.

The injector is QUERY-ONLY: it never writes to Azure AI Search. This script
stands in for your real ingestion pipeline — it embeds each document with the
SAME OpenAI-compatible endpoint + model + dimension the policy is configured
with, then uploads the documents (vector + filterable fields + text) via the
index push API.

Provision the index first with ./setup-store.sh, then run this. Re-running is
idempotent per document id (`mergeOrUpload` overwrites).

Corpus format (JSON array of objects); only `text` is required:
    [
      {"id": "doc-1", "text": "...", "source": "a.md",
       "tenant": "acme", "lang": "en", "status": "published"},
      ...
    ]
Any keys other than `id`/`text` become index fields verbatim — they MUST exist
as filterable fields in the index (setup-store.sh creates namespace + the
FILTER_FIELDS you pass). `namespace` is added automatically from --namespace
(a per-doc `namespace` key overrides it). The embedding lands in --vector-field
and the chunk text in --text-field.

Usage (real OpenAI + Azure AI Search):
    OPENAI_API_KEY=sk-... AZURE_SEARCH_API_KEY=... \
    python3 ingest.py \
      --endpoint https://<service>.search.windows.net \
      --index ai-rag-injector \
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


def http_json(url, payload, headers, timeout, method="POST"):
    data = json.dumps(payload).encode("utf-8")
    req = urllib.request.Request(url, data=data, headers=headers, method=method)
    try:
        with urllib.request.urlopen(req, timeout=timeout) as resp:
            raw = resp.read().decode("utf-8")
            return json.loads(raw) if raw else {}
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
    p = argparse.ArgumentParser(description="Ingest test docs into Azure AI Search for the RAG injector.")
    p.add_argument("--endpoint", default=os.environ.get("AZURE_SEARCH_ENDPOINT", ""),
                   help="https://<service>.search.windows.net (no /indexes suffix)")
    p.add_argument("--index", default=os.environ.get("INDEX", "ai-rag-injector"))
    p.add_argument("--namespace", default=os.environ.get("NAMESPACE", "docs-prod"),
                   help="namespace field value the policy filters on (must match policy config)")
    p.add_argument("--corpus", default=os.path.join(HERE, "sample-docs.json"),
                   help="path to a JSON corpus (default: bundled sample-docs.json)")
    p.add_argument("--embed-base-url", default=os.environ.get("EMBED_BASE_URL", "https://api.openai.com/v1"),
                   help="OpenAI-compatible base URL (no /embeddings suffix)")
    p.add_argument("--model", default=os.environ.get("EMBED_MODEL", "text-embedding-3-small"))
    p.add_argument("--dimension", type=int, default=int(os.environ.get("DIMENSION", "1536")),
                   help="vector size; MUST equal the index vector-field dimension and policy embedder.dimension")
    p.add_argument("--vector-field", default=os.environ.get("VECTOR_FIELD", "embedding"),
                   help="Collection(Edm.Single) field the embedding is written to (policy vectordb.vectorField)")
    p.add_argument("--text-field", default=os.environ.get("TEXT_FIELD", "text"),
                   help="field the policy reads chunk text from (policy vectordb.textField)")
    p.add_argument("--auth-header", default=os.environ.get("EMBED_AUTH_HEADER", "Authorization"))
    p.add_argument("--auth-scheme", default=os.environ.get("EMBED_AUTH_SCHEME", "Bearer"),
                   help='empty string for raw-key endpoints (e.g. Azure OpenAI api-key)')
    p.add_argument("--api-version", default=os.environ.get("API_VERSION", "2024-07-01"))
    p.add_argument("--timeout", type=float, default=float(os.environ.get("TIMEOUT", "30")))
    args = p.parse_args()

    if not args.endpoint:
        sys.exit("ERROR: --endpoint (or AZURE_SEARCH_ENDPOINT) is required.")
    search_key = os.environ.get("AZURE_SEARCH_API_KEY", "")
    if not search_key:
        sys.exit("ERROR: AZURE_SEARCH_API_KEY is required.")
    embed_key = os.environ.get("OPENAI_API_KEY") or os.environ.get("EMBED_API_KEY", "")

    with open(args.corpus, encoding="utf-8") as fh:
        docs = json.load(fh)
    if not isinstance(docs, list) or not docs:
        sys.exit(f"ERROR: {args.corpus} must be a non-empty JSON array")

    print(f"==> Embedding {len(docs)} docs via {args.embed_base_url} "
          f"({args.model}, dim {args.dimension})")
    actions = []
    for i, doc in enumerate(docs):
        if "text" not in doc:
            sys.exit(f"ERROR: doc #{i} has no 'text' field")
        rec = {k: v for k, v in doc.items() if k not in RESERVED}
        rec.setdefault("namespace", args.namespace)
        rec["id"] = str(doc.get("id", i + 1))
        rec[args.text_field] = doc["text"]
        rec[args.vector_field] = embed(doc["text"], args, embed_key)
        rec["@search.action"] = "mergeOrUpload"
        actions.append(rec)
        print(f"    [{i + 1}/{len(docs)}] {doc.get('id', i + 1)}")

    headers = {"api-key": search_key, "Content-Type": "application/json"}
    url = f"{args.endpoint.rstrip('/')}/indexes/{args.index}/docs/index?api-version={args.api_version}"
    print(f"==> Uploading {len(actions)} docs into {args.index} (namespace {args.namespace})")
    result = http_json(url, {"value": actions}, headers, args.timeout)
    failed = [r for r in result.get("value", []) if not r.get("status", True)]
    if failed:
        sys.exit(f"ERROR: {len(failed)} docs failed to index:\n"
                 + json.dumps(failed, indent=2))
    print("==> Done. Send a chat request through the gateway and look for x-rag-injected: true.")


if __name__ == "__main__":
    main()
