# Playground — `ai-rag-injector-policy-openai-pinecone`

Local Docker stack to exercise the Pinecone RAG-injector variant end-to-end:

- **local-flex** — Omni Replica (`mulesoft/flex-gateway:1.11.0`) on `:8185`
- **mock-service** — MockServer canned to look like an OpenAI-compatible
  embeddings endpoint and an upstream LLM, on `:8080`
- **pinecone-local** — real [Pinecone Local](https://docs.pinecone.io/guides/operations/local-development)
  emulator (in-memory, no API key), control plane on `:5080`, first index
  data plane on `:5081`

The vector store is **not mocked** — it's the real Pinecone data-plane REST
surface (emulated). The embedder and LLM are mocked so you can run offline.

> Pinecone Local is `linux/amd64` only and runs under emulation on arm64
> Macs — expect a slower first boot.

## Run

```sh
make run
```

## One-time index setup (required — the policy is query-only)

Unlike a cache, the RAG injector **never writes** to Pinecone. Documents must
be seeded first. Pinecone Local also boots with no indexes, so the bundled
idempotent script creates the index **and seeds a couple of sample chunks**
(standing in for your ingestion pipeline):

```sh
# Pinecone Local (defaults: control http://localhost:5080, data
# http://localhost:5081, index=ai-rag-injector, dimension=3 to match the mock
# embedder, namespace=local-dev)
./init-pinecone.sh

# Real Pinecone serverless
PINECONE_CONTROL_URL=https://api.pinecone.io \
PINECONE_DATA_URL="https://<index>-<proj>.svc.<region>.pinecone.io" \
PINECONE_API_KEY="<your-pinecone-key>" \
INDEX=ai-rag-injector DIMENSION=1536 NAMESPACE=docs-prod \
  ./init-pinecone.sh
```

The script:
1. Creates the index (metric=cosine, `DIMENSION` size) if absent.
2. Upserts two sample document chunks into `NAMESPACE`.

Pinecone filters metadata natively (Mongo-style), so — unlike Qdrant — there
is no explicit payload-index step.

## Send a request

The mock embedder always returns `[0.1, 0.2, 0.3]`, matching the seeded
chunks' vectors, so retrieval reliably hits:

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

## Inspect Pinecone state

```sh
# Index stats
curl -sS -X POST http://localhost:5081/describe_index_stats \
  -H 'Api-Key: pclocal' -H 'X-Pinecone-API-Version: 2025-01' \
  -H 'Content-Type: application/json' -d '{}'

# Run a query directly (same shape the policy issues)
curl -sS -X POST http://localhost:5081/query \
  -H 'Api-Key: pclocal' -H 'X-Pinecone-API-Version: 2025-01' \
  -H 'Content-Type: application/json' \
  -d '{"vector":[0.1,0.2,0.3],"topK":3,"includeMetadata":true,"filter":{"namespace":{"$eq":"local-dev"}}}'
```

## Hit Pinecone serverless instead

`config/api.yaml` is gitignored so it can hold operator-local secrets. Copy
`config/api.example.yaml` to `config/api.yaml`, switch the `vectordb` block to
the serverless settings (uncomment the Cloud block, set `indexHost` and
`apiKey` from the console). Drop the `pinecone-local` service from the compose
file. Run `./init-pinecone.sh` against the serverless index so the seed data
exists there too. Restart with `make run`.
