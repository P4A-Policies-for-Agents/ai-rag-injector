# Playground — `ai-rag-injector-policy-openai-azure-ai-search`

Local Docker stack to exercise the Azure AI Search RAG-injector variant
end-to-end:

- **local-flex** — Omni Replica (`mulesoft/flex-gateway:1.11.0`) on `:8185`
- **mock-service** — MockServer canned to look like **all three** upstreams on
  `:8080`: an OpenAI-compatible embeddings endpoint, the Azure AI Search REST
  surface, and an upstream LLM.

> **Azure AI Search ships no local emulator.** Unlike the Qdrant and Pinecone
> playgrounds — which run a real (emulated) vector store — the Azure variant
> mocks the search REST surface (`POST /indexes/ai-rag-injector/docs/search`)
> in MockServer, pre-seeded with two sample chunks. This keeps the playground
> fully offline. To exercise the real Azure data plane, point
> `vectordb.endpoint` at a live Azure AI Search service (see below).

## Run

```sh
make run
```

No index-setup script: the search mock in `config/mockserver/init.json` already
returns two seeded chunks (scored `0.95` and `0.88`), so retrieval hits
immediately.

## Send a request

The mock embedder always returns `[0.1, 0.2, 0.3]` and the mock search endpoint
always returns the two seeded chunks above the default `similarityThreshold`
(`0.75`), so retrieval reliably injects:

```sh
curl -sS -X POST http://localhost:8185/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"what is the rag injector"}]}' \
  -i
```

The forwarded request carries `x-rag-injected: true` and `x-rag-chunks: 2`, and
the mock LLM's reply comes back. The injected context (the seeded chunk text
plus a `Sources:` list, since `citations: true` in the example config) is in the
request body the upstream received — inspect the gateway logs for the structured
`inject` line.

Raise `similarityThreshold` above the seeded scores (e.g. `0.99`), or set
`namespace` to something the seeded chunks don't carry, to see
`x-rag-injected: false` (nothing injected, body forwarded untouched).

## Query the mock search surface directly

```sh
# Same shape the policy issues (api-version + vectorQueries + optional filter)
curl -sS -X POST \
  'http://localhost:8080/indexes/ai-rag-injector/docs/search?api-version=2024-07-01' \
  -H 'api-key: mock-key' -H 'Content-Type: application/json' \
  -d '{"count":false,"vectorQueries":[{"kind":"vector","vector":[0.1,0.2,0.3],"fields":"embedding","k":4}]}'
```

## Hit real Azure AI Search instead

`config/api.yaml` is gitignored so it can hold operator-local secrets. Copy
`config/api.example.yaml` to `config/api.yaml`, switch the `upstream`,
`embedder`, and `vectordb` blocks to the real settings (uncomment the Cloud
lines, set `vectordb.endpoint` + `apiKey` from the Azure portal and a real
OpenAI key). Because the injector is **query-only**, create and populate the
Azure index out-of-band first:

1. Create an index with a vector field (default `embedding`) of dimension
   matching `embedder.dimension`, a text field (default `text`), a `namespace`
   field, and any fields you filter on.
2. Ingest chunks: chunk → embed with the same `embedder.model` → push to the
   index with a `namespace` value matching the policy `namespace`.

Then restart with `make run`.

> **Scoring note.** Azure's `@search.score` is a **reranked** relevance score
> (BM25 + vector + optional semantic), not bounded cosine similarity — it can
> exceed `1.0`. Tune `similarityThreshold` / `minRelevance` against real
> traffic rather than assuming a 0..1 range.
