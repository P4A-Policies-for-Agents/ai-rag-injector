#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
#
# Idempotent one-shot setup + seed for a Pinecone index used by
# ai-rag-injector-policy-openai-pinecone.
#
# Unlike a semantic cache, the RAG injector is QUERY-ONLY — it never writes
# to the store. Documents must be ingested out-of-band. This script stands
# in for that ingestion pipeline in the playground: it
#   1. Creates the index if missing (metric=cosine, your dimension).
#   2. Upserts a few sample document chunks with a `text` metadata field so
#      retrieval actually returns context.
#
# Pinecone metadata fields are filtered natively (Mongo-style), so — unlike
# Qdrant — no explicit payload index step is required.
#
# Usage (Pinecone Local emulator — defaults):
#   ./init-pinecone.sh
#
# Usage (real Pinecone serverless):
#   PINECONE_CONTROL_URL=https://api.pinecone.io \
#   PINECONE_API_KEY=<your-pinecone-key> \
#   INDEX=ai-rag-injector \
#   DIMENSION=1536 \
#   NAMESPACE=docs-prod \
#     ./init-pinecone.sh
#   # then read INDEX_HOST from the create response / console and set it as
#   # vectordb.indexHost in your ApiInstance config.
#
# Defaults target the local Pinecone Local emulator started by
# docker-compose.yaml (control plane http://localhost:5080, first index data
# plane http://localhost:5081, dimension 3 to match the mock embedder, no
# real API key required).

set -euo pipefail

PINECONE_CONTROL_URL="${PINECONE_CONTROL_URL:-http://localhost:5080}"
PINECONE_DATA_URL="${PINECONE_DATA_URL:-http://localhost:5081}"
PINECONE_API_KEY="${PINECONE_API_KEY:-pclocal}"
INDEX="${INDEX:-ai-rag-injector}"
DIMENSION="${DIMENSION:-3}"
NAMESPACE="${NAMESPACE:-local-dev}"

hdr=(-H "Api-Key: $PINECONE_API_KEY" -H "X-Pinecone-API-Version: 2025-01" -H 'Content-Type: application/json')

echo "==> Control plane: $PINECONE_CONTROL_URL  index=$INDEX  dimension=$DIMENSION"

# 1. Create the index if missing. A 409 means it already exists.
status=$(curl -sS -o /tmp/pinecone-idx.json -w '%{http_code}' -X POST \
  "$PINECONE_CONTROL_URL/indexes" "${hdr[@]}" \
  -d "{\"name\":\"$INDEX\",\"dimension\":$DIMENSION,\"metric\":\"cosine\",\"spec\":{\"serverless\":{\"cloud\":\"aws\",\"region\":\"us-east-1\"}}}")

if [[ "$status" == "201" || "$status" == "200" ]]; then
  echo "    index created"
elif [[ "$status" == "409" ]]; then
  echo "    index already exists — skipping create"
else
  echo "    unexpected status $status from POST /indexes:"; cat /tmp/pinecone-idx.json; echo
fi

# Give Pinecone Local a moment to bring the data plane up.
sleep 1

# 2. Seed sample document chunks into the data plane. The mock embedder
#    always returns [0.1, 0.2, 0.3], so any vector close to that direction
#    scores high; we store the same direction so the playground reliably
#    retrieves.
echo "==> Seeding sample documents (data plane $PINECONE_DATA_URL, namespace \"$NAMESPACE\")"
curl -sS -X POST "$PINECONE_DATA_URL/vectors/upsert" "${hdr[@]}" \
  -d "{
    \"vectors\": [
      {
        \"id\": \"doc-1\",
        \"values\": [0.1, 0.2, 0.3],
        \"metadata\": {
          \"namespace\": \"$NAMESPACE\",
          \"tenant\": \"acme\",
          \"text\": \"Omni Gateway policies are WebAssembly modules built with the PDK.\",
          \"source\": \"pdk-overview.md\"
        }
      },
      {
        \"id\": \"doc-2\",
        \"values\": [0.11, 0.19, 0.31],
        \"metadata\": {
          \"namespace\": \"$NAMESPACE\",
          \"tenant\": \"acme\",
          \"text\": \"The AI RAG Injector retrieves context on the request leg and never touches the response, so streaming is unaffected.\",
          \"source\": \"rag-injector-how-to.md\"
        }
      }
    ]
  }" >/dev/null

echo "==> Done. Index \"$INDEX\" is ready and seeded."
