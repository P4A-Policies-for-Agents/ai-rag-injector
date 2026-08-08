# Vector store scripts — Qdrant

Out-of-band helpers for the **AI RAG Injector (OpenAI-compatible embedder +
Qdrant)** policy. The injector is **query-only** — it never provisions the
collection or writes documents. These two scripts do that setup for you against
a **real** Qdrant (self-hosted or Qdrant Cloud):

| Script | Concern | Language |
|---|---|---|
| `setup-store.sh` | Provision **structure**: create the collection (Cosine, your dimension) + the `keyword` payload indexes the policy filters on. | bash + curl |
| `ingest.py` | Ingest **test data**: embed a corpus with the same OpenAI-compatible endpoint/model/dimension the policy uses, and upsert it with `namespace` + payload. | Python 3 (stdlib only) |
| `sample-docs.json` | Bundled default corpus (6 chunks; mixed `tenant`/`lang`/`status` so you can exercise `metadataFilters` and identity-aware retrieval). | data |

> For a fully **offline** trial (no real Qdrant, no real embedder) use the
> playground instead: `implementation/playground/init-qdrant.sh` seeds the
> emulated local container. These `scripts/` are for exercising the
> **deployed** policy against real infrastructure.

## 1. Provision structure

```sh
QDRANT_URL=https://<cluster>.<region>.aws.cloud.qdrant.io:6333 \
QDRANT_API_KEY=<your-qdrant-key> \
COLLECTION=ai-rag-injector \
DIMENSION=1536 \
INDEX_FIELDS="tenant lang status" \
  ./setup-store.sh
```

`DIMENSION` **must** equal the policy's `embedder.dimension`. `INDEX_FIELDS`
are the extra `keyword` payload indexes for anything you filter on
(`metadataFilters` fields + `identityFilterField`); `namespace` is always
indexed. Idempotent — safe to re-run.

## 2. Ingest test data

```sh
OPENAI_API_KEY=sk-... QDRANT_API_KEY=<your-qdrant-key> \
python3 ingest.py \
  --qdrant-url https://<cluster>.<region>.aws.cloud.qdrant.io:6333 \
  --collection ai-rag-injector \
  --embed-base-url https://api.openai.com/v1 \
  --model text-embedding-3-small --dimension 1536 \
  --namespace docs-prod \
  --corpus sample-docs.json
```

- Point `--corpus` at your own JSON array to ingest real content; omit it to
  use `sample-docs.json`. Only `text` is required per doc; `id` sets the point
  id; every other key becomes a payload field (so add whatever you filter on).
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
alignment, that `--namespace` matches, and that filtered fields were indexed in
step 1.
