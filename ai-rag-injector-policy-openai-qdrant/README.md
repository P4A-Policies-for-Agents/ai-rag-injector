# `ai-rag-injector-policy-openai-qdrant`

Qdrant variant of the AI RAG Injector policy family. Performs **gateway-side
Retrieval-Augmented Generation** on the request leg, using:

- An **OpenAI-compatible embedder** (`POST /v1/embeddings`) — works with OpenAI,
  Azure OpenAI, vLLM, HF TEI, Ollama, LocalAI, Together, Fireworks, Anyscale,
  DeepInfra, Groq.
- **Qdrant** (self-hosted Docker / Kubernetes / Qdrant Cloud) as the vector
  store, queried via `POST /collections/{collection}/points/search`.

The policy embeds the caller's latest user turn, retrieves the most relevant
document chunks, assembles a context block, and injects it into the outbound
LLM request. **The response leg is never touched — token streaming is
unaffected.**

> **Query-only.** This policy never writes to Qdrant. Document chunks must be
> ingested out-of-band by your own pipeline, each with a `namespace` payload
> field and a text payload field (default `text`). See
> [One-time Qdrant setup](#one-time-qdrant-setup).

## Configuration reference

All fields live under the policy block in your `ApiInstance`. Required fields
are marked **R**.

| Field | Type | Default | Notes |
|---|---|---|---|
| `namespace` **R** | string | — | Logical partition. Sent as a `namespace` retrieval filter clause; documents must be ingested with a matching `namespace` payload field. |
| `embedder.baseUrl` **R** | string (url) | `https://api.openai.com/v1` | OpenAI-compatible base. Policy appends `/embeddings`. |
| `embedder.model` **R** | string | `text-embedding-3-small` | Sent in the request body. MUST match the model used to ingest documents. |
| `embedder.apiKey` | string (secret) | — | Optional for unauthenticated self-hosted servers. |
| `embedder.authHeader` | string | `Authorization` | Use `api-key` for Azure OpenAI; `X-API-Key` for some self-hosted. |
| `embedder.authScheme` | string | `Bearer` | Empty string for raw-key endpoints (e.g. Azure OpenAI uses raw key in `api-key`). |
| `embedder.dimension` **R** | integer | — | Vector dimension. Sent to OpenAI as `dimensions`; response validated to match. MUST equal the Qdrant collection vector size and the ingestion embedding size. |
| `embedder.timeoutMs` | integer | `5000` | |
| `vectordb.baseUrl` **R** | string (url) | — | Qdrant base URL (e.g. `http://qdrant:6333` or `https://<cluster>.<region>.aws.cloud.qdrant.io:6333`). Policy appends `/collections`. |
| `vectordb.collection` **R** | string | — | Collection holding the ingested chunks. Must already exist with `Cosine` distance and matching vector size. |
| `vectordb.textField` | string | `text` | Payload field holding each chunk's retrievable text. |
| `vectordb.apiKey` | string (secret) | — | API key for Qdrant Cloud (sent as `api-key` header). Omit for unauthenticated self-hosted. |
| `vectordb.timeoutMs` | integer | `5000` | |
| `topK` | integer | `4` | Max chunks to retrieve before gating (1–50). |
| `similarityThreshold` | number | `0.75` | Per-chunk minimum cosine similarity (0..1). Chunks below are dropped. Set `1.01` to disable retrieval. |
| `minRelevance` | number | `0.0` | Whole-set gate: if the best surviving chunk is below this, NOTHING is injected. `0` disables. |
| `maxContextTokens` | integer | `0` | Approx token budget for the injected block (~4 chars/token). Whole chunks in rank order until overflow. `0` = unlimited. |
| `injectionMode` | enum | `system_prepend` | `system_prepend`, `system_message`, `user_prepend`, `off` (retrieve + score, don't mutate — headers only). |
| `contextTemplate` | string | — | Template with `{context}` and `{citations}` placeholders. Empty = built-in default. |
| `citations` | boolean | `false` | Append a `Sources:` list built from each chunk's `citationField`. |
| `citationField` | string | `source` | Payload field used as the citation label. Falls back to the chunk id when absent. |
| `metadataFilters` | array<{field,value}> | `[]` | Static payload filters applied to every retrieval (logical AND). |
| `identityFilterField` | string | — | When set, the caller's `client_id`/`principal` is added as a filter on this payload field (identity-aware retrieval). If enabled but no identity is present, retrieval is SKIPPED (fail-safe). Requires an upstream auth policy. |
| `promptExtractor` | enum | `openai` | LLM wire format: `openai`, `anthropic`, `cohere`, `mistral`, `bedrock`, `vertex`. |
| `failureMode` | enum | `fail_open` | `fail_open`: embedder/store error forwards the request untouched. `fail_closed`: returns `503` and raises a policy violation. |

## One-time Qdrant setup

The injector is **query-only** — it never writes. You must ingest document
chunks out-of-band, and Qdrant requires an **explicit collection** AND an
**explicit `keyword` payload index** on every field the policy filters by
(`namespace`, plus any `metadataFilters` field and the `identityFilterField`),
or `/points/search` 400s with `Index required but not found`.

The variant playground ships an idempotent script that creates the collection,
the payload indexes, and a couple of sample chunks (standing in for your
ingestion pipeline):

```sh
# Local Qdrant Docker (no auth)
COLLECTION=ai-rag-injector DIMENSION=1536 NAMESPACE=local-dev \
  ./implementation/playground/init-qdrant.sh

# Qdrant Cloud
QDRANT_URL=https://<cluster>.<region>.aws.cloud.qdrant.io \
QDRANT_API_KEY=<your-qdrant-cloud-api-key> \
COLLECTION=ai-rag-injector DIMENSION=1536 NAMESPACE=local-dev \
  ./implementation/playground/init-qdrant.sh
```

For real use, point `collection`/`namespace` at data your own pipeline has
populated (chunk → embed with the same `embedder.model` → upsert with a
`namespace` payload and a `text` payload).

## Deployment

Policies in this repo are published and released through the **P4A MCP server**
(`submit_policy` / `deploy_policy`) — the only supported path. Do not publish
via the Exchange API or `anypoint-cli` directly.

Once deployed, **attach the policy** in API Manager to the API instance
fronting your LLM provider, with at minimum `namespace`, `embedder.dimension`,
`vectordb.baseUrl`, and `vectordb.collection` set (`vectordb.apiKey` for Qdrant
Cloud). **Verify** with a `curl` — the forwarded request carries the
`x-rag-injected` header (see below), and the response reflects the injected
context.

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
| `x-rag-injected: false` always | Threshold too high, empty collection, or embedder dimension ≠ collection vector size | Lower `similarityThreshold` to ~0.5 to debug; confirm the collection has points in the configured `namespace`; verify `embedder.dimension` matches the collection. |
| retrieval error `upstream 400: ... Index required but not found` | Collection missing a `keyword` payload index on `namespace` (or a filter field) | Run `init-qdrant.sh`; indexing is retroactive — existing points stay valid. |
| retrieval error `upstream 404` | Collection doesn't exist on the configured `vectordb.baseUrl` | Run `init-qdrant.sh`, or verify `vectordb.collection`. |
| retrieval error `upstream 401/403` (Cloud) | Missing/invalid `vectordb.apiKey` | Confirm the Qdrant Cloud key is present and not rotated. |
| `503` returned to client | `failureMode=fail_closed` and Qdrant or embedder unreachable | Check `vectordb.baseUrl`/`embedder.baseUrl` reachable from gateway pods. |
| `x-rag-injected: false` only when identity filtering is on | `identityFilterField` set but no upstream auth policy (no caller identity) | Add an authentication policy ahead of this one, or clear `identityFilterField`. |
| `embedder.dimension` rejected at startup | Embedder returned a different size than configured | Match `dimension` to the model (e.g. `text-embedding-3-small` → 1536, `-3-large` → 3072). |
| Non-JSON request bodies pass through unchanged | By design — only JSON LLM chat bodies are processed | N/A. |

## Local trial

See [`implementation/playground/README.md`](./implementation/playground/README.md)
for a one-command Docker stack (Flex Replica + MockServer canned to look like an
OpenAI embedder and LLM + a real Qdrant container, pre-seeded with sample docs).

See [`docs/how_to.md`](./docs/how_to.md) for worked configuration recipes.

## Compatibility

| | |
|---|---|
| Min Flex Gateway version | `1.11.0` |
| PDK version | `1.8.0`+ |
| Wasm target | `wasm32-wasip1` |
| Qdrant API surface | v1 REST (`/collections`, `/points/search`) |

## License

Apache 2.0. See [`../LICENSE`](../LICENSE).
