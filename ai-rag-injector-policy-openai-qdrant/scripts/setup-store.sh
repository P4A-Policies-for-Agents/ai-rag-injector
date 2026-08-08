#!/usr/bin/env bash
# SPDX-License-Identifier: Apache-2.0
# Copyright (c) 2026 Salesforce, Inc.
#
# Provision the Qdrant collection + payload indexes the AI RAG Injector
# (OpenAI-compatible embedder + Qdrant) policy needs — STRUCTURE ONLY.
#
# This is the out-of-band provisioning step the policy CANNOT do for you: the
# injector is query-only and never creates the collection or its indexes. Run
# this once per collection, before ingesting (see ingest.py) and before
# attaching the policy.
#
# What it does (all idempotent):
#   1. Creates the collection if missing — Cosine distance, vector size =
#      DIMENSION (must equal embedder.dimension in the policy config).
#   2. Creates a `keyword` payload index on `namespace` (always filtered by
#      the policy) and on every field in INDEX_FIELDS (metadataFilters /
#      identityFilterField). Qdrant does NOT auto-index payload — an
#      unindexed filtered field makes /points/search 400 with
#      "Index required but not found", which fail_open swallows silently.
#
# Usage (real Qdrant Cloud):
#   QDRANT_URL=https://<cluster>.<region>.aws.cloud.qdrant.io:6333 \
#   QDRANT_API_KEY=<your-qdrant-key> \
#   COLLECTION=ai-rag-injector \
#   DIMENSION=1536 \
#   INDEX_FIELDS="tenant lang status" \
#     ./setup-store.sh
#
# Usage (self-hosted, no auth):
#   QDRANT_URL=http://localhost:6333 DIMENSION=1536 ./setup-store.sh
#
# Env vars (all optional except where noted):
#   QDRANT_URL      Qdrant base URL            (default http://localhost:6333)
#   QDRANT_API_KEY  api-key header value       (default empty — self-hosted)
#   COLLECTION      collection name            (default ai-rag-injector)
#   DIMENSION       vector size                (default 1536; use 3 for the
#                                               playground mock embedder)
#   INDEX_FIELDS    extra keyword payload      (default "tenant lang status")
#                   indexes, space-separated

set -euo pipefail

QDRANT_URL="${QDRANT_URL:-http://localhost:6333}"
QDRANT_API_KEY="${QDRANT_API_KEY:-}"
COLLECTION="${COLLECTION:-ai-rag-injector}"
DIMENSION="${DIMENSION:-1536}"
INDEX_FIELDS="${INDEX_FIELDS:-tenant lang status}"

auth=()
if [[ -n "$QDRANT_API_KEY" ]]; then
  auth=(-H "api-key: $QDRANT_API_KEY")
fi

echo "==> Target: $QDRANT_URL/collections/$COLLECTION (dimension=$DIMENSION)"

# 1. Create collection if missing.
status=$(curl -sS -o /dev/null -w '%{http_code}' \
  "$QDRANT_URL/collections/$COLLECTION" "${auth[@]}")

if [[ "$status" == "200" ]]; then
  echo "    collection already exists — skipping create"
else
  echo "    creating collection (GET returned $status)"
  curl -sS -X PUT "$QDRANT_URL/collections/$COLLECTION" \
    "${auth[@]}" -H 'Content-Type: application/json' \
    -d "{\"vectors\":{\"size\":$DIMENSION,\"distance\":\"Cosine\"}}" >/dev/null
fi

# 2. Create the payload indexes the policy filters on. PUT is idempotent.
#    `namespace` is always required; the rest cover metadataFilters and
#    identityFilterField. Qdrant indexes existing points retroactively, so
#    this is safe to run against a pre-populated collection too.
for field in namespace $INDEX_FIELDS; do
  echo "==> Ensuring payload index on \"$field\" (keyword)"
  curl -sS -X PUT "$QDRANT_URL/collections/$COLLECTION/index" \
    "${auth[@]}" -H 'Content-Type: application/json' \
    -d "{\"field_name\":\"$field\",\"field_schema\":\"keyword\"}" >/dev/null
done

echo "==> Structure ready. Verify payload indexes:"
echo "    curl -sS $QDRANT_URL/collections/$COLLECTION ${QDRANT_API_KEY:+-H 'api-key: ***'} | jq '.result.payload_schema'"
echo "==> Next: ingest documents with  ./ingest.py  (the collection is empty until you do)."
