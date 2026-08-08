# Vector store scripts — Pinecone

Out-of-band helpers for the **AI RAG Injector (OpenAI-compatible embedder +
Pinecone)** policy. The injector is **query-only** — it never provisions the
index or writes documents. These two scripts do that setup for you against a
**real** Pinecone serverless project:

| Script | Concern | Language |
|---|---|---|
| `setup-store.sh` | Provision **structure**: create the serverless index (cosine, your dimension) and print the per-index host. Pinecone indexes metadata natively, so there is **no** field-index step. | bash + curl |
| `ingest.py` | Ingest **test data**: embed a corpus with the same OpenAI-compatible endpoint/model/dimension the policy uses, and upsert it with `namespace` + metadata. | Python 3 (stdlib only) |
| `sample-docs.json` | Bundled default corpus (6 chunks; mixed `tenant`/`lang`/`status` so you can exercise `metadataFilters` and identity-aware retrieval). | data |

> For a fully **offline** trial (no real Pinecone, no real embedder) use the
> playground instead: `implementation/playground/init-pinecone.sh` seeds the
> emulated local container. These `scripts/` are for exercising the **deployed**
> policy against real infrastructure.

> **`namespace` is a metadata field here, not Pinecone's native namespace.** The
> policy filters on a metadata field literally named `namespace` so the config
> shape stays identical across the Qdrant/Pinecone/Azure siblings. Both scripts
> write it into each vector's `metadata`.

## 1. Provision structure

```sh
PINECONE_API_KEY=<your-pinecone-key> \
INDEX=ai-rag-injector \
DIMENSION=1536 \
CLOUD=aws REGION=us-east-1 \
  ./setup-store.sh
```

`DIMENSION` **must** equal the policy's `embedder.dimension`, and `metric` is
`cosine` (the `similarityThreshold`/`minRelevance` gates assume cosine). The
script prints the **index host** — copy it into the policy's
`vectordb.indexHost` and pass it to `ingest.py` as `--index-host`. Idempotent —
a 409 (already exists) is treated as success.

## 2. Ingest test data

```sh
OPENAI_API_KEY=sk-... PINECONE_API_KEY=<your-pinecone-key> \
python3 ingest.py \
  --index-host https://ai-rag-injector-xxxx.svc.<region>.pinecone.io \
  --embed-base-url https://api.openai.com/v1 \
  --model text-embedding-3-small --dimension 1536 \
  --namespace docs-prod \
  --corpus sample-docs.json
```

- `--index-host` is required — it's printed by `setup-store.sh` (or read it from
  the Pinecone console). Vectors are upserted via `POST {index-host}/vectors/upsert`.
- Point `--corpus` at your own JSON array to ingest real content; omit it to use
  `sample-docs.json`. Only `text` is required per doc; `id` sets the vector id;
  every other key becomes a `metadata` field (so add whatever you filter on).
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
alignment, that `--namespace` matches the policy config, and that the
`indexHost` in the policy points at the index you ingested into.
