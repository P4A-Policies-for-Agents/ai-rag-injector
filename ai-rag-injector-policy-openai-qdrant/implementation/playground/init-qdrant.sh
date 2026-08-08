#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
#
# Idempotent one-shot setup + seed for a Qdrant collection used by
# ai-rag-injector-policy-openai-qdrant.
#
# Unlike a semantic cache, the RAG injector is QUERY-ONLY — it never writes
# to the store. Documents must be ingested out-of-band. This script stands
# in for that ingestion pipeline in the playground: it
#   1. Creates the collection if missing (Cosine distance, your dimension).
#   2. Creates a `keyword` payload index on `namespace` (and `tenant`, used
#      by the optional identity-aware retrieval demo) so the policy's
#      filter on `/points/search` doesn't 400 with "Index required".
#   3. Upserts a few sample document chunks with a `text` payload field so
#      retrieval actually returns context.
#
# Why payload indexes:
#   Qdrant does NOT auto-index payload fields. Filters against unindexed
#   keyword fields are rejected. The policy filters every retrieval by the
#   `namespace` payload field (plus any configured metadata / identity
#   field), so those fields must be indexed before traffic hits Qdrant.
#
# Usage:
#   QDRANT_URL=https://<cluster>.<region>.aws.cloud.qdrant.io \
#   QDRANT_API_KEY=<your-qdrant-key> \
#   COLLECTION=ai-rag-injector \
#   DIMENSION=1536 \
#   NAMESPACE=local-dev \
#     ./init-qdrant.sh
#
# Defaults work for the local Docker container used by docker-compose.yaml
# (no auth, http://localhost:6333, dimension 3 to match the mock embedder).

set -euo pipefail

QDRANT_URL="${QDRANT_URL:-http://localhost:6333}"
QDRANT_API_KEY="${QDRANT_API_KEY:-}"
COLLECTION="${COLLECTION:-ai-rag-injector}"
DIMENSION="${DIMENSION:-3}"
NAMESPACE="${NAMESPACE:-local-dev}"

auth=()
if [[ -n "$QDRANT_API_KEY" ]]; then
  auth=(-H "api-key: $QDRANT_API_KEY")
fi

echo "==> Target: $QDRANT_URL/collections/$COLLECTION (dimension=$DIMENSION)"

# 1. Create collection if missing.
status=$(curl -sS -o /tmp/qdrant-coll.json -w '%{http_code}' \
  "$QDRANT_URL/collections/$COLLECTION" "${auth[@]}")

if [[ "$status" == "200" ]]; then
  echo "    collection already exists — skipping create"
else
  echo "    creating collection (got $status from GET)"
  curl -sS -X PUT "$QDRANT_URL/collections/$COLLECTION" \
    "${auth[@]}" -H 'Content-Type: application/json' \
    -d "{\"vectors\":{\"size\":$DIMENSION,\"distance\":\"Cosine\"}}" >/dev/null
fi

# 2. Create the payload indexes the policy filters on. PUT is idempotent —
#    Qdrant returns 200 OK whether or not the index already exists.
for field in namespace tenant; do
  echo "==> Ensuring payload index on \"$field\" (keyword)"
  curl -sS -X PUT "$QDRANT_URL/collections/$COLLECTION/index" \
    "${auth[@]}" -H 'Content-Type: application/json' \
    -d "{\"field_name\":\"$field\",\"field_schema\":\"keyword\"}" >/dev/null
done

# 3. Seed sample document chunks. The mock embedder always returns
#    [0.1, 0.2, 0.3], so any vector close to that direction scores high;
#    we store the same direction so the playground reliably retrieves.
echo "==> Seeding sample documents into namespace \"$NAMESPACE\""
curl -sS -X PUT "$QDRANT_URL/collections/$COLLECTION/points?wait=true" \
  "${auth[@]}" -H 'Content-Type: application/json' \
  -d "{
    \"points\": [
      {
        \"id\": 1,
        \"vector\": [0.1, 0.2, 0.3],
        \"payload\": {
          \"namespace\": \"$NAMESPACE\",
          \"tenant\": \"acme\",
          \"text\": \"Omni Gateway policies are WebAssembly modules built with the PDK.\",
          \"source\": \"pdk-overview.md\"
        }
      },
      {
        \"id\": 2,
        \"vector\": [0.11, 0.19, 0.31],
        \"payload\": {
          \"namespace\": \"$NAMESPACE\",
          \"tenant\": \"acme\",
          \"text\": \"The AI RAG Injector retrieves context on the request leg and never touches the response, so streaming is unaffected.\",
          \"source\": \"rag-injector-how-to.md\"
        }
      }
    ]
  }" >/dev/null

echo "==> Done. Collection \"$COLLECTION\" is ready and seeded."
