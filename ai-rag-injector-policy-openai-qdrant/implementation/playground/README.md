# Playground — `ai-rag-injector-policy-openai-qdrant`

Local Docker stack to exercise the Qdrant RAG-injector variant end-to-end:

- **local-flex** — Omni Replica (`mulesoft/flex-gateway:1.11.0`) on `:8185`
- **mock-service** — MockServer canned to look like an OpenAI-compatible
  embeddings endpoint and an upstream LLM, on `:8080`
- **qdrant** — real [Qdrant](https://qdrant.tech/) OSS container, in-memory,
  on `:6333`

The vector store is **not mocked** — it's the real Qdrant REST surface. The
embedder and LLM are mocked so you can run offline.

## Run

```sh
make run
```

## One-time collection setup (required — the policy is query-only)

Unlike a cache, the RAG injector **never writes** to Qdrant. Documents must be
seeded first. Qdrant also boots empty AND requires an explicit `keyword`
payload index on every field the policy filters by (`namespace`, plus any
`metadataFilters` field and the `identityFilterField`), or `/points/search`
400s with `Index required but not found`.

The bundled idempotent script creates the collection, the indexes, **and seeds
a couple of sample chunks** (standing in for your ingestion pipeline):

```sh
# Local Docker (defaults: http://localhost:6333, collection=ai-rag-injector,
# dimension=3 to match the mock embedder, namespace=local-dev)
./init-qdrant.sh

# Real model (e.g. text-embedding-3-small → 1536) against a real embedder
COLLECTION=ai-rag-injector DIMENSION=1536 NAMESPACE=docs-prod ./init-qdrant.sh

# Qdrant Cloud
QDRANT_URL="https://<cluster>.<region>.aws.cloud.qdrant.io" \
QDRANT_API_KEY="<your-qdrant-cloud-api-key>" \
COLLECTION=ai-rag-injector DIMENSION=1536 NAMESPACE=docs-prod \
  ./init-qdrant.sh
```

The script:
1. Creates the collection (Cosine distance, `DIMENSION` size) if absent.
2. Ensures `keyword` payload indexes on `namespace` and `tenant`.
3. Upserts two sample document chunks into `NAMESPACE`.

Safe to re-run (PUT is idempotent on every endpoint).

## Send a request

The mock embedder always returns `[0.1, 0.2, 0.3]`, matching the seeded chunks'
vectors, so retrieval reliably hits:

```sh
curl -sS -X POST http://localhost:8185/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"what is the rag injector"}]}' \
  -i
```

The forwarded request carries `x-rag-injected: true` and `x-rag-chunks: 2`, and
the mock LLM's reply comes back. The injected context (the seeded chunk text
plus a `Sources:` list, since `citations: true` in the example config) is in
the request body the upstream received — inspect the gateway logs for the
structured `inject` line.

Point `namespace` at an empty partition, or raise `similarityThreshold` above
`1.0`, to see `x-rag-injected: false` (nothing injected, body forwarded
untouched).

## Inspect Qdrant state

```sh
# Collection info + counts
curl -sS http://localhost:6333/collections/ai-rag-injector

# Run a search directly (same shape the policy issues)
curl -sS -X POST http://localhost:6333/collections/ai-rag-injector/points/search \
  -H 'Content-Type: application/json' \
  -d '{"vector":[0.1,0.2,0.3],"limit":3,"with_payload":true,"filter":{"must":[{"key":"namespace","match":{"value":"local-dev"}}]}}'
```

## Hit Qdrant Cloud instead

`config/api.yaml` is gitignored so it can hold operator-local secrets. Copy
`config/api.example.yaml` to `config/api.yaml`, switch the `vectordb` block to
the Qdrant Cloud settings (uncomment the Cloud block, set `baseUrl` and
`apiKey`), and set a real `embedder.apiKey` if you're using a real embedder.
Drop the `qdrant` service from the compose file. Run `./init-qdrant.sh` against
the Cloud cluster so the indexes and seed data exist there too. Restart with
`make run`.
