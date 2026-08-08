#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
#
# Provision the Azure AI Search index the AI RAG Injector
# (OpenAI-compatible embedder + Azure AI Search) policy needs — STRUCTURE ONLY.
#
# This is the out-of-band provisioning step the policy CANNOT do for you: the
# injector is query-only and never creates the index. Run this once, before
# ingesting (see ingest.py) and before attaching the policy.
#
# What it does (idempotent — PUT create-or-update):
#   Creates/updates an index with:
#     * key field           id            (Edm.String, retrievable)
#     * text field          TEXT_FIELD    (Edm.String, retrievable/searchable)
#     * vector field        VECTOR_FIELD  (Collection(Edm.Single), dimension =
#                           DIMENSION, HNSW + cosine profile) — the policy sends
#                           a vector query against this field.
#     * filterable fields   namespace + FILTER_FIELDS (Edm.String, filterable) —
#                           the policy's namespace clause, metadataFilters and
#                           identityFilterField all use OData $filter, so every
#                           field you filter on must be `filterable`.
#     * citation field      CITATION_FIELD (Edm.String, retrievable)
#
#   NOTE: Azure ranks with a reranked @search.score (BM25 + vector + reranker),
#   NOT raw cosine — tune the policy's similarityThreshold against your corpus.
#   Azure has no local emulator; this always targets a real search service.
#
# Usage:
#   AZURE_SEARCH_ENDPOINT=https://<service>.search.windows.net \
#   AZURE_SEARCH_API_KEY=<admin-key> \
#   INDEX=ai-rag-injector \
#   DIMENSION=1536 \
#   FILTER_FIELDS="tenant lang status" \
#     ./setup-store.sh
#
# Env vars:
#   AZURE_SEARCH_ENDPOINT   required — https://<service>.search.windows.net
#   AZURE_SEARCH_API_KEY    required — admin key (create needs admin, not query)
#   INDEX                   index name         (default ai-rag-injector)
#   DIMENSION               vector size        (default 1536)
#   VECTOR_FIELD            vector field name  (default embedding)
#   TEXT_FIELD              chunk text field   (default text)
#   CITATION_FIELD          citation field     (default source)
#   FILTER_FIELDS           extra filterable string fields (default "tenant lang status")
#   API_VERSION             REST API version   (default 2024-07-01)

set -euo pipefail

AZURE_SEARCH_ENDPOINT="${AZURE_SEARCH_ENDPOINT:-}"
AZURE_SEARCH_API_KEY="${AZURE_SEARCH_API_KEY:-}"
INDEX="${INDEX:-ai-rag-injector}"
DIMENSION="${DIMENSION:-1536}"
VECTOR_FIELD="${VECTOR_FIELD:-embedding}"
TEXT_FIELD="${TEXT_FIELD:-text}"
CITATION_FIELD="${CITATION_FIELD:-source}"
FILTER_FIELDS="${FILTER_FIELDS:-tenant lang status}"
API_VERSION="${API_VERSION:-2024-07-01}"

if [[ -z "$AZURE_SEARCH_ENDPOINT" || -z "$AZURE_SEARCH_API_KEY" ]]; then
  echo "ERROR: AZURE_SEARCH_ENDPOINT and AZURE_SEARCH_API_KEY are required." >&2
  exit 1
fi

endpoint="${AZURE_SEARCH_ENDPOINT%/}"
hdr=(-H "api-key: $AZURE_SEARCH_API_KEY" -H 'Content-Type: application/json')

echo "==> Endpoint: $endpoint  index=$INDEX  dimension=$DIMENSION  vectorField=$VECTOR_FIELD"

# Build the filterable-field JSON (namespace is always filterable; FILTER_FIELDS
# adds the metadataFilters / identityFilterField fields).
filter_json=""
for f in namespace $FILTER_FIELDS; do
  filter_json+="{\"name\":\"$f\",\"type\":\"Edm.String\",\"filterable\":true,\"retrievable\":true},"
done

read -r -d '' body <<JSON || true
{
  "name": "$INDEX",
  "fields": [
    {"name": "id", "type": "Edm.String", "key": true, "retrievable": true},
    {"name": "$TEXT_FIELD", "type": "Edm.String", "searchable": true, "retrievable": true},
    {"name": "$CITATION_FIELD", "type": "Edm.String", "retrievable": true},
    $filter_json
    {"name": "$VECTOR_FIELD", "type": "Collection(Edm.Single)", "searchable": true,
     "dimensions": $DIMENSION, "vectorSearchProfile": "hnsw-cosine"}
  ],
  "vectorSearch": {
    "algorithms": [{"name": "hnsw-alg", "kind": "hnsw",
      "hnswParameters": {"metric": "cosine", "m": 4, "efConstruction": 400, "efSearch": 500}}],
    "profiles": [{"name": "hnsw-cosine", "algorithm": "hnsw-alg"}]
  }
}
JSON

status=$(curl -sS -o /tmp/azsearch-idx.json -w '%{http_code}' -X PUT \
  "$endpoint/indexes/$INDEX?api-version=$API_VERSION" "${hdr[@]}" -d "$body")

if [[ "$status" == "200" || "$status" == "201" ]]; then
  echo "==> Structure ready (index created or updated)."
else
  echo "ERROR: unexpected status $status from PUT /indexes/$INDEX:" >&2
  cat /tmp/azsearch-idx.json >&2; echo >&2
  exit 1
fi

echo "    set policy  vectordb.endpoint:    $endpoint"
echo "    set policy  vectordb.indexName:   $INDEX"
echo "    set policy  vectordb.vectorField: $VECTOR_FIELD"
echo "==> Next: ingest documents with  ./ingest.py  (the index is empty until you do)."
