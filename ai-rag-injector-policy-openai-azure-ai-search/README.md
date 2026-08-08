# `ai-rag-injector-policy-openai-azure-ai-search`

Azure AI Search variant of the AI RAG Injector policy family. Performs
**gateway-side Retrieval-Augmented Generation** on the request leg, using:

- An **OpenAI-compatible embedder** (`POST /v1/embeddings`) — works with OpenAI,
  Azure OpenAI, vLLM, HF TEI, Ollama, LocalAI, Together, Fireworks, Anyscale,
  DeepInfra, Groq.
- **Azure AI Search** as the vector store, queried via
  `POST /indexes/{index}/docs/search?api-version=…` with a `vectorQueries`
  entry and an optional OData `$filter`.

The policy embeds the caller's latest user turn, retrieves the most relevant
document chunks, assembles a context block, and injects it into the outbound
LLM request. **The response leg is never touched — token streaming is
unaffected.**

> **Query-only.** This policy never writes to the index. Document chunks must be
> ingested out-of-band by your own pipeline, each with a `namespace` field, a
> text field (default `text`), and a vector field (default `embedding`). See
> [One-time Azure AI Search setup](#one-time-azure-ai-search-setup).

## Configuration reference

All fields live under the policy block in your `ApiInstance`. Required fields
are marked **R**.

| Field | Type | Default | Notes |
|---|---|---|---|
| `namespace` **R** | string | — | Logical partition. Sent as a `namespace eq '…'` OData filter clause; documents must be ingested with a matching `namespace` field. |
| `embedder.baseUrl` **R** | string (url) | `https://api.openai.com/v1` | OpenAI-compatible base. Policy appends `/embeddings`. |
| `embedder.model` **R** | string | `text-embedding-3-small` | Sent in the request body. MUST match the model used to ingest documents. |
| `embedder.apiKey` | string (secret) | — | Optional for unauthenticated self-hosted servers. |
| `embedder.authHeader` | string | `Authorization` | Use `api-key` for Azure OpenAI; `X-API-Key` for some self-hosted. |
| `embedder.authScheme` | string | `Bearer` | Empty string for raw-key endpoints (e.g. Azure OpenAI uses raw key in `api-key`). |
| `embedder.dimension` **R** | integer | — | Vector dimension. Sent to OpenAI as `dimensions`; response validated to match. MUST equal the Azure index vector-field dimension and the ingestion embedding size. |
| `embedder.timeoutMs` | integer | `5000` | |
| `vectordb.endpoint` **R** | string (url) | — | Azure AI Search service endpoint (e.g. `https://<service>.search.windows.net`). Policy appends `/indexes/{index}/docs/search`. |
| `vectordb.indexName` **R** | string | — | Target search index name. |
| `vectordb.apiKey` **R** | string (secret) | — | Azure AI Search admin or query key. Sent as the `api-key` header. |
| `vectordb.vectorField` | string | `embedding` | Index field holding the vector, targeted by `vectorQueries[].fields`. |
| `vectordb.textField` | string | `text` | Index field holding each chunk's retrievable text. |
| `vectordb.apiVersion` | string | `2024-07-01` | Azure Search REST API version (query string). |
| `vectordb.timeoutMs` | integer | `5000` | |
| `topK` | integer | `4` | Max chunks to retrieve before gating (1–50). Sent as `vectorQueries[].k`. |
| `similarityThreshold` | number | `0.75` | Per-chunk minimum score. Chunks below are dropped. **Azure `@search.score` is a reranked relevance score (BM25 + vector + optional semantic), NOT bounded cosine — it can exceed 1.** Tune against real traffic. |
| `minRelevance` | number | `0.0` | Whole-set gate: if the best surviving chunk is below this, NOTHING is injected. `0` disables. |
| `maxContextTokens` | integer | `0` | Approx token budget for the injected block (~4 chars/token). Whole chunks in rank order until overflow. `0` = unlimited. |
| `injectionMode` | enum | `system_prepend` | `system_prepend`, `system_message`, `user_prepend`, `off` (retrieve + score, don't mutate — headers only). |
| `contextTemplate` | string | — | Template with `{context}` and `{citations}` placeholders. Empty = built-in default. |
| `citations` | boolean | `false` | Append a `Sources:` list built from each chunk's `citationField`. |
| `citationField` | string | `source` | Index field used as the citation label. Falls back to the chunk id when absent. |
| `metadataFilters` | array<{field,value}> | `[]` | Static filters applied to every retrieval, combined into the OData `$filter` (logical AND). Each becomes `field eq 'value'`. |
| `identityFilterField` | string | — | When set, the caller's `client_id`/`principal` is added as a filter on this index field (identity-aware retrieval). If enabled but no identity is present, retrieval is SKIPPED (fail-safe). Requires an upstream auth policy. |
| `promptExtractor` | enum | `openai` | LLM wire format: `openai`, `anthropic`, `cohere`, `mistral`, `bedrock`, `vertex`. |
| `failureMode` | enum | `fail_open` | `fail_open`: embedder/store error forwards the request untouched. `fail_closed`: returns `503` and raises a policy violation. |

## One-time Azure AI Search setup

The injector is **query-only** — it never writes. You must ingest document
chunks out-of-band. Azure AI Search has **no local emulator**, so there is no
seed script; provision a real index (or use the fully-mocked playground below).

1. **Create an index** with:
   - a vector field (default `embedding`) with `dimensions` equal to
     `embedder.dimension` and an HNSW/vector profile,
   - a text field (default `text`),
   - a `namespace` field matching the policy `namespace`,
   - optionally a citation field (default `source`) and any fields you filter on.
2. **Ingest**: chunk → embed with the *same* `embedder.model` → push documents
   to the index with the `namespace` and vector/text fields populated.

Azure filters via OData `$filter`, so filterable fields must be marked
`filterable` in the index schema.

## Deployment

Policies in this repo are published and released through the **P4A MCP server**
(`submit_policy` / `deploy_policy`) — the only supported path. Do not publish
via the Exchange API or `anypoint-cli` directly.

Once deployed, **attach the policy** in API Manager to the API instance
fronting your LLM provider, with at minimum `namespace`, `embedder.dimension`,
`vectordb.endpoint`, `vectordb.indexName`, and `vectordb.apiKey` set. **Verify**
with a `curl` — the forwarded request carries the `x-rag-injected` header (see
below), and the response reflects the injected context.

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
| `x-rag-injected: false` always | Threshold too high, empty index, or embedder dimension ≠ index vector-field dimension | Lower `similarityThreshold` to debug; confirm the index has vectors in the configured `namespace`; verify `embedder.dimension` matches the vector field. |
| retrieval error `upstream 401/403` | Missing/invalid `vectordb.apiKey` | Confirm the Azure Search key is present and not rotated. |
| retrieval error `upstream 404` | Wrong `vectordb.endpoint` or `indexName` | Copy the exact service endpoint from the Azure portal; confirm the index exists. |
| retrieval error `upstream 400` | `vectorField` not a vector field, or `apiVersion` unsupported | Confirm `vectorField` targets the index's vector field and `apiVersion` is supported by your service. |
| `503` returned to client | `failureMode=fail_closed` and Azure Search or embedder unreachable | Check `vectordb.endpoint`/`embedder.baseUrl` reachable from gateway pods. |
| `x-rag-injected: false` only when identity filtering is on | `identityFilterField` set but no upstream auth policy (no caller identity) | Add an authentication policy ahead of this one, or clear `identityFilterField`. |
| Filter has no effect / `400` on `$filter` | Field not marked `filterable` in the index schema | Mark the field `filterable` and reindex. |
| Non-JSON request bodies pass through unchanged | By design — only JSON LLM chat bodies are processed | N/A. |

## Local trial

See [`implementation/playground/README.md`](./implementation/playground/README.md)
for a one-command Docker stack (Flex Replica + a single MockServer canned to
look like the OpenAI embedder, the Azure AI Search REST surface, and the LLM —
Azure ships no local emulator, so the search surface is mocked and pre-seeded).

See [`docs/how_to.md`](./docs/how_to.md) for worked configuration recipes.

## Compatibility

| | |
|---|---|
| Min Flex Gateway version | `1.11.0` |
| PDK version | `1.8.0`+ |
| Wasm target | `wasm32-wasip1` |
| Azure AI Search API surface | `POST /indexes/{index}/docs/search`, API version `2024-07-01` |

## License

Apache 2.0. See [`../LICENSE`](../LICENSE).
