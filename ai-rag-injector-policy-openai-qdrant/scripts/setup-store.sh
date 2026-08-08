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

# Wrapper: run a curl, set REQ_CODE to the HTTP status, and abort on an
# unexpected response so an auth failure (401/403) or a bad request can't
# masquerade as success. Pass the codes that are OK for this call as extra
# args; any other code (and always 401/403) aborts with the response body.
# REQ_CODE is set on the caller's shell (req is NOT run in $(...)) so its abort
# reliably kills the whole script rather than just a command-substitution
# subshell.
tmp_body="$(mktemp)"
trap 'rm -f "$tmp_body"' EXIT
REQ_CODE=""
req() {  # req <METHOD> <url> <ok-code...> -- [curl args…]   sets REQ_CODE
  local method="$1" url="$2"; shift 2
  local ok=() arg
  while [[ $# -gt 0 && "$1" != "--" ]]; do ok+=("$1"); shift; done
  [[ "${1:-}" == "--" ]] && shift
  REQ_CODE=$(curl -sS -o "$tmp_body" -w '%{http_code}' -X "$method" "$url" "${auth[@]}" "$@")
  for arg in "${ok[@]}"; do [[ "$REQ_CODE" == "$arg" ]] && return 0; done
  echo "ERROR: $method $url returned HTTP $REQ_CODE:" >&2
  cat "$tmp_body" >&2; echo >&2
  if [[ "$REQ_CODE" == "401" || "$REQ_CODE" == "403" ]]; then
    echo "  (auth failure — check QDRANT_API_KEY is scoped to THIS cluster)" >&2
  fi
  exit 1
}

# 1. Create collection if missing. 200 => exists; 404 => create; 401/403 or any
#    other status aborts via req() rather than silently falling through to a
#    doomed create.
req GET "$QDRANT_URL/collections/$COLLECTION" 200 404 --
if [[ "$REQ_CODE" == "200" ]]; then
  echo "    collection already exists — skipping create"
else
  echo "    collection not found — creating (Cosine, size=$DIMENSION)"
  req PUT "$QDRANT_URL/collections/$COLLECTION" 200 -- \
    -H 'Content-Type: application/json' \
    -d "{\"vectors\":{\"size\":$DIMENSION,\"distance\":\"Cosine\"}}"
fi

# 2. Create the payload indexes the policy filters on. PUT is idempotent.
#    `namespace` is always required; the rest cover metadataFilters and
#    identityFilterField. Qdrant indexes existing points retroactively, so
#    this is safe to run against a pre-populated collection too.
for field in namespace $INDEX_FIELDS; do
  echo "==> Ensuring payload index on \"$field\" (keyword)"
  req PUT "$QDRANT_URL/collections/$COLLECTION/index" 200 -- \
    -H 'Content-Type: application/json' \
    -d "{\"field_name\":\"$field\",\"field_schema\":\"keyword\"}"
done

echo "==> Structure ready. Verify payload indexes:"
echo "    curl -sS $QDRANT_URL/collections/$COLLECTION ${QDRANT_API_KEY:+-H 'api-key: ***'} | jq '.result.payload_schema'"
echo "==> Next: ingest documents with  ./ingest.py  (the collection is empty until you do)."
