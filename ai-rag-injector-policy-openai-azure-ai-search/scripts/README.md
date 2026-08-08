# Vector store scripts — Azure AI Search

Out-of-band helpers for the **AI RAG Injector (OpenAI-compatible embedder +
Azure AI Search)** policy. The injector is **query-only** — it never provisions
the index or writes documents. These two scripts do that setup for you against a
**real** Azure AI Search service (Azure has **no local emulator**):

| Script | Concern | Language |
|---|---|---|
| `setup-store.sh` | Provision **structure**: create/update the index with a `Collection(Edm.Single)` vector field on an HNSW/cosine profile, plus the filterable string fields the policy's OData `$filter` clauses need. | bash + curl |
| `ingest.py` | Ingest **test data**: embed a corpus with the same OpenAI-compatible endpoint/model/dimension the policy uses, and push the docs (vector + fields + text) via the index API. | Python 3 (stdlib only) |
| `sample-docs.json` | Bundled default corpus (6 chunks; mixed `tenant`/`lang`/`status` so you can exercise `metadataFilters` and identity-aware retrieval). | data |

> Azure AI Search has no offline emulator — the playground uses MockServer canned
> responses, not a real index. These `scripts/` are the way to exercise the
> **deployed** policy end-to-end against a real search service.

> **Scoring is not cosine.** Azure returns a reranked `@search.score`
> (BM25 + vector + reranker), which can exceed 1.0 — tune the policy's
> `similarityThreshold`/`minRelevance` against your corpus rather than copying
> values from the Qdrant/Pinecone (cosine) variants.

## 1. Provision structure

```sh
AZURE_SEARCH_ENDPOINT=https://<service>.search.windows.net \
AZURE_SEARCH_API_KEY=<admin-key> \
INDEX=ai-rag-injector \
DIMENSION=1536 \
VECTOR_FIELD=embedding \
FILTER_FIELDS="tenant lang status" \
  ./setup-store.sh
```

- `DIMENSION` **must** equal the policy's `embedder.dimension` and the vector
  field's `dimensions`.
- `FILTER_FIELDS` are the extra **filterable** fields for anything you filter on
  (`metadataFilters` fields + `identityFilterField`); `namespace` is always
  filterable. A field not marked filterable in the index makes the policy's
  OData `$filter` fail at query time.
- Creating an index needs an **admin** key (not a query key). `PUT` is
  create-or-update, so re-running is idempotent.

## 2. Ingest test data

```sh
OPENAI_API_KEY=sk-... AZURE_SEARCH_API_KEY=<admin-key> \
python3 ingest.py \
  --endpoint https://<service>.search.windows.net \
  --index ai-rag-injector \
  --embed-base-url https://api.openai.com/v1 \
  --model text-embedding-3-small --dimension 1536 \
  --vector-field embedding \
  --namespace docs-prod \
  --corpus sample-docs.json
```

- Point `--corpus` at your own JSON array to ingest real content; omit it to use
  `sample-docs.json`. Only `text` is required per doc; `id` sets the key; every
  other key becomes an index field (so it must exist as a filterable field —
  see step 1).
- `--namespace` **must** match the policy's configured `namespace`.
- The embedder flags **must** match the policy's `embedder` block (same model
  and dimension, or retrieval compares incomparable vectors). For **Azure
  OpenAI** as the embedder: `--auth-header api-key --auth-scheme ""` and a
  deployment-scoped `--embed-base-url`.

## 3. Verify

```sh
curl -sS -X POST https://<your-api>/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"what is the rag injector"}]}' -i
```

Look for `x-rag-injected: true` / `x-rag-chunks: N` on the forwarded request
(and the gateway `inject` log line). If it's always `false`, check dimension
alignment, that `--namespace` matches, that filtered fields are filterable in
the index (step 1), and that `similarityThreshold` isn't set above Azure's
reranked score range for your corpus.
