#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
#
# Provision the Pinecone serverless index the AI RAG Injector
# (OpenAI-compatible embedder + Pinecone) policy needs — STRUCTURE ONLY.
#
# This is the out-of-band provisioning step the policy CANNOT do for you: the
# injector is query-only and never creates the index. Run this once, before
# ingesting (see ingest.py) and before attaching the policy.
#
# What it does (idempotent):
#   1. Creates a serverless index if missing — metric=cosine (the
#      similarityThreshold/minRelevance gates assume cosine; dotproduct or
#      euclidean return scores on a different scale), dimension = DIMENSION
#      (must equal embedder.dimension in the policy config).
#   2. Prints the per-index HOST — copy it into the policy's
#      vectordb.indexHost and pass it to ingest.py as --index-host.
#
# Pinecone indexes metadata natively (Mongo-style), so — unlike Qdrant — there
# is NO separate payload/field-index step.
#
# Usage (real Pinecone serverless):
#   PINECONE_API_KEY=<your-pinecone-key> \
#   INDEX=ai-rag-injector \
#   DIMENSION=1536 \
#   CLOUD=aws REGION=us-east-1 \
#     ./setup-store.sh
#
# Env vars:
#   PINECONE_API_KEY       required — Api-Key header value
#   PINECONE_CONTROL_URL   control plane (default https://api.pinecone.io)
#   INDEX                  index name        (default ai-rag-injector)
#   DIMENSION              vector size       (default 1536)
#   CLOUD / REGION         serverless spec   (default aws / us-east-1)

set -euo pipefail

PINECONE_CONTROL_URL="${PINECONE_CONTROL_URL:-https://api.pinecone.io}"
PINECONE_API_KEY="${PINECONE_API_KEY:-}"
INDEX="${INDEX:-ai-rag-injector}"
DIMENSION="${DIMENSION:-1536}"
CLOUD="${CLOUD:-aws}"
REGION="${REGION:-us-east-1}"

if [[ -z "$PINECONE_API_KEY" ]]; then
  echo "ERROR: PINECONE_API_KEY is required." >&2
  exit 1
fi

hdr=(-H "Api-Key: $PINECONE_API_KEY" -H "X-Pinecone-API-Version: 2025-01" -H 'Content-Type: application/json')

echo "==> Control plane: $PINECONE_CONTROL_URL  index=$INDEX  dimension=$DIMENSION  ($CLOUD/$REGION)"

# 1. Create the index if missing. 409 => already exists.
status=$(curl -sS -o /tmp/pinecone-idx.json -w '%{http_code}' -X POST \
  "$PINECONE_CONTROL_URL/indexes" "${hdr[@]}" \
  -d "{\"name\":\"$INDEX\",\"dimension\":$DIMENSION,\"metric\":\"cosine\",\"spec\":{\"serverless\":{\"cloud\":\"$CLOUD\",\"region\":\"$REGION\"}}}")

if [[ "$status" == "201" || "$status" == "200" ]]; then
  echo "    index created"
elif [[ "$status" == "409" ]]; then
  echo "    index already exists — skipping create"
else
  echo "ERROR: unexpected status $status from POST /indexes:" >&2
  cat /tmp/pinecone-idx.json >&2; echo >&2
  exit 1
fi

# 2. Resolve and print the per-index host (needed for vectordb.indexHost).
host=$(curl -sS "$PINECONE_CONTROL_URL/indexes/$INDEX" "${hdr[@]}" \
  | grep -o '"host"[[:space:]]*:[[:space:]]*"[^"]*"' | head -1 | sed 's/.*"host"[[:space:]]*:[[:space:]]*"\([^"]*\)".*/\1/')

echo "==> Structure ready."
if [[ -n "$host" ]]; then
  echo "    index host: https://$host"
  echo "    set policy  vectordb.indexHost: https://$host"
  echo "    ingest with ./ingest.py --index-host https://$host"
else
  echo "    (could not parse host automatically — read it from the Pinecone console)"
fi
echo "==> Next: ingest documents with  ./ingest.py  (the index is empty until you do)."
