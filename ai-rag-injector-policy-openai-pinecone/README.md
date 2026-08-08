# `ai-rag-injector-policy-openai-pinecone`

Pinecone variant of the AI RAG Injector policy family. Performs **gateway-side
Retrieval-Augmented Generation** on the request leg, using:

- An **OpenAI-compatible embedder** (`POST /v1/embeddings`) — works with OpenAI,
  Azure OpenAI, vLLM, HF TEI, Ollama, LocalAI, Together, Fireworks, Anyscale,
  DeepInfra, Groq.
- **Pinecone** (serverless) as the vector store, queried via `POST /query`
  against the per-index host.

The policy embeds the caller's latest user turn, retrieves the most relevant
document chunks, assembles a context block, and injects it into the outbound
LLM request. **The response leg is never touched — token streaming is
unaffected.**

> **Query-only.** This policy never writes to Pinecone. Document chunks must be
> ingested out-of-band by your own pipeline, each with a `namespace` metadata
> field and a text metadata field (default `text`). See
> [One-time Pinecone setup](#one-time-pinecone-setup).

## Configuration reference

All fields live under the policy block in your `ApiInstance`. Required fields
are marked **R**.

| Field | Type | Default | Notes |
|---|---|---|---|
| `namespace` **R** | string | — | Logical partition. Sent as a `namespace` metadata filter clause; documents must be ingested with a matching `namespace` metadata field. |
| `embedder.baseUrl` **R** | string (url) | `https://api.openai.com/v1` | OpenAI-compatible base. Policy appends `/embeddings`. |
| `embedder.model` **R** | string | `text-embedding-3-small` | Sent in the request body. MUST match the model used to ingest documents. |
| `embedder.apiKey` | string (secret) | — | Optional for unauthenticated self-hosted servers. |
| `embedder.authHeader` | string | `Authorization` | Use `api-key` for Azure OpenAI; `X-API-Key` for some self-hosted. |
| `embedder.authScheme` | string | `Bearer` | Empty string for raw-key endpoints (e.g. Azure OpenAI uses raw key in `api-key`). |
| `embedder.dimension` **R** | integer | — | Vector dimension. Sent to OpenAI as `dimensions`; response validated to match. MUST equal the Pinecone index dimension and the ingestion embedding size. |
| `embedder.timeoutMs` | integer | `5000` | |
| `vectordb.indexHost` **R** | string (url) | — | Per-index host from the Pinecone console (e.g. `https://idx-abc.svc.<region>.pinecone.io`). Policy appends `/query`. Index MUST use `metric=cosine`. |
| `vectordb.apiKey` **R** | string (secret) | — | Pinecone API key. Sent as the `Api-Key` header. |
| `vectordb.textField` | string | `text` | Metadata field holding each chunk's retrievable text. |
| `vectordb.timeoutMs` | integer | `5000` | |
| `topK` | integer | `4` | Max chunks to retrieve before gating (1–50). |
| `similarityThreshold` | number | `0.75` | Per-chunk minimum cosine similarity (0..1). Chunks below are dropped. Set `1.01` to disable retrieval. |
| `minRelevance` | number | `0.0` | Whole-set gate: if the best surviving chunk is below this, NOTHING is injected. `0` disables. |
| `maxContextTokens` | integer | `0` | Approx token budget for the injected block (~4 chars/token). Whole chunks in rank order until overflow. `0` = unlimited. |
| `injectionMode` | enum | `system_prepend` | `system_prepend`, `system_message`, `user_prepend`, `off` (retrieve + score, don't mutate — headers only). |
| `contextTemplate` | string | — | Template with `{context}` and `{citations}` placeholders. Empty = built-in default. |
| `citations` | boolean | `false` | Append a `Sources:` list built from each chunk's `citationField`. |
| `citationField` | string | `source` | Metadata field used as the citation label. Falls back to the chunk id when absent. |
| `metadataFilters` | array<{field,value}> | `[]` | Static metadata filters applied to every retrieval (logical AND). |
| `identityFilterField` | string | — | When set, the caller's `client_id`/`principal` is added as a filter on this metadata field (identity-aware retrieval). If enabled but no identity is present, retrieval is SKIPPED (fail-safe). Requires an upstream auth policy. |
| `promptExtractor` | enum | `openai` | LLM wire format: `openai`, `anthropic`, `cohere`, `mistral`, `bedrock`, `vertex`. |
| `failureMode` | enum | `fail_open` | `fail_open`: embedder/store error forwards the request untouched. `fail_closed`: returns `503` and raises a policy violation. |

## One-time Pinecone setup

The injector is **query-only** — it never writes. You must ingest document
chunks out-of-band. Pinecone filters metadata natively (Mongo-style), so —
unlike Qdrant — no explicit payload-index step is needed; you only need the
index to exist with `metric=cosine` and the right dimension.

The variant playground ships an idempotent script that creates the index and
a couple of sample chunks (standing in for your ingestion pipeline):

```sh
# Pinecone Local emulator (no real key)
INDEX=ai-rag-injector DIMENSION=1536 NAMESPACE=local-dev \
  ./implementation/playground/init-pinecone.sh

# Real Pinecone serverless
PINECONE_CONTROL_URL=https://api.pinecone.io \
PINECONE_DATA_URL="https://<index>-<proj>.svc.<region>.pinecone.io" \
PINECONE_API_KEY=<your-pinecone-key> \
INDEX=ai-rag-injector DIMENSION=1536 NAMESPACE=local-dev \
  ./implementation/playground/init-pinecone.sh
```

For real use, point `indexHost`/`namespace` at data your own pipeline has
populated (chunk → embed with the same `embedder.model` → upsert with a
`namespace` metadata field and a `text` metadata field).

## Deployment

Policies in this repo are published and released through the **P4A MCP server**
(`submit_policy` / `deploy_policy`) — the only supported path. Do not publish
via the Exchange API or `anypoint-cli` directly.

Once deployed, **attach the policy** in API Manager to the API instance
fronting your LLM provider, with at minimum `namespace`, `embedder.dimension`,
`vectordb.indexHost`, and `vectordb.apiKey` set. **Verify** with a `curl` — the
forwarded request carries the `x-rag-injected` header (see below), and the
response reflects the injected context.

## Observability headers

Stamped on the **forwarded request** (the policy never touches the response):

| Header | Value |
|---|---|
| `x-rag-injected` | `true` when context was injected, else `false`. |
| `x-rag-namespace` | The configured `namespace`. |
| `x-rag-chunks` | Number of chunks in the injected block. |

## Troubleshooting

| Symptom | Likely cause | Fix |
|---|---|---|
| `x-rag-injected: false` always | Threshold too high, empty index, or embedder dimension ≠ index dimension | Lower `similarityThreshold` to ~0.5 to debug; confirm the index has vectors in the configured `namespace`; verify `embedder.dimension` matches the index. |
| retrieval error `upstream 401/403` | Missing/invalid `vectordb.apiKey` | Confirm the Pinecone key is present and not rotated. |
| retrieval error `upstream 404` | Wrong `vectordb.indexHost` (host is per-index, not the control plane) | Copy the exact index host from the Pinecone console. |
| `503` returned to client | `failureMode=fail_closed` and Pinecone or embedder unreachable | Check `vectordb.indexHost`/`embedder.baseUrl` reachable from gateway pods. |
| `x-rag-injected: false` only when identity filtering is on | `identityFilterField` set but no upstream auth policy (no caller identity) | Add an authentication policy ahead of this one, or clear `identityFilterField`. |
| `embedder.dimension` rejected at startup | Embedder returned a different size than configured | Match `dimension` to the model (e.g. `text-embedding-3-small` → 1536, `-3-large` → 3072). |
| Non-JSON request bodies pass through unchanged | By design — only JSON LLM chat bodies are processed | N/A. |

## Local trial

See [`implementation/playground/README.md`](./implementation/playground/README.md)
for a one-command Docker stack (Flex Replica + MockServer canned to look like an
OpenAI embedder and LLM + a real Pinecone Local emulator, pre-seeded with sample
docs).

See [`docs/how_to.md`](./docs/how_to.md) for worked configuration recipes.

## Compatibility

| | |
|---|---|
| Min Flex Gateway version | `1.11.0` |
| PDK version | `1.8.0`+ |
| Wasm target | `wasm32-wasip1` |
| Pinecone API surface | serverless data plane (`POST /query`), API version `2025-01` |

## License

Apache 2.0. See [`../LICENSE`](../LICENSE).
