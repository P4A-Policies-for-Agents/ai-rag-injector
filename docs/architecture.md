# AI RAG Injector — Architecture

**Status:** Shipped (Qdrant, Pinecone, Azure AI Search variants)
**Date:** 2026-08-07
**Policy family:** `ai-rag-injector`
**First variant:** `ai-rag-injector-policy-openai-qdrant`

## 1. Purpose & Positioning

Perform **Retrieval-Augmented Generation at the gateway boundary**. On the
request leg the policy embeds the caller's latest user turn, retrieves the most
relevant document chunks from a vector store, assembles a context block, and
injects it into the outbound LLM request body. The upstream LLM then answers
with that context in-prompt. No application changes, no per-app retrieval
client, no model-provider change.

**Request-leg only.** Unlike the sibling `ai-semantic-cache` family, this
policy has **no `on_response` filter at all**. It reads and rewrites the
outbound request and then gets out of the way — the upstream response,
including any SSE token stream, flows back to the client completely untouched.
This is the single most important architectural invariant of the family.

**Feature scope (v1).** Beyond baseline retrieve-and-inject parity, v1 ships
six differentiators, all enforced centrally at the gateway:

1. **Namespace isolation** — every retrieval is filtered by a `namespace`
   payload clause, so tenants/routes never share documents.
2. **Identity-aware retrieval** — optionally fold the authenticated caller's
   `client_id`/`principal` into the retrieval filter (e.g. a `tenant` field).
   Fail-safe: if enabled but no identity is present, retrieval is skipped
   rather than widened to the whole corpus.
3. **Relevance gating** — a per-chunk `similarityThreshold` floor plus a
   whole-set `minRelevance` gate that injects nothing when even the best chunk
   is weak, so irrelevant context never pollutes the prompt.
4. **Token budget** — `maxContextTokens` caps the injected block, including
   whole chunks in rank order until the next would overflow (≈4 chars/token
   heuristic; no tokenizer dependency in wasm).
5. **Citations** — an optional `Sources:` list built from each chunk's
   citation field.
6. **Multi-format injection** — six LLM wire formats and four injection modes
   (`system_prepend`, `system_message`, `user_prepend`, `off`).

**Embedder coverage.** The OpenAI-compatible embedder targets any endpoint
speaking `POST /v1/embeddings` — OpenAI, Azure OpenAI (via base-URL override +
`api-key` auth header), Together, Fireworks, Anyscale, DeepInfra, Groq, and
self-hosted vLLM / HF TEI / Ollama / LocalAI — in one binary.

**Non-goals (v1).**
- Ingestion / indexing (the policy is query-only; documents are ingested
  out-of-band).
- Re-ranking with a cross-encoder (top-k by vector similarity only).
- Response-leg processing of any kind (streaming, citation post-injection,
  answer grounding checks).
- Query rewriting / multi-hop retrieval.
- Embedding cache (each request re-embeds its query).

## 2. Naming Convention

Follows the repo's `ai-*` going-forward convention (shared with
`ai-semantic-cache`). Cargo crate names use underscores:
`ai_rag_injector_core`, `ai_rag_injector_openai_qdrant`. Variants are named
after the **protocol** (`openai`) and the **store** (`qdrant`), not a single
hosted provider — so one variant binary covers many providers.

## 3. Repository Layout

```
ai-rag-injector/
├── README.md                                    # family overview + variant matrix
├── Cargo.toml                                   # workspace
├── Makefile                                     # fan-out build/test
├── docs/
│   └── architecture.md                          # this document
├── ai-rag-injector-core/                        # rlib, workspace crate
│   └── src/
│       ├── lib.rs
│       ├── config.rs                            # enums: InjectionMode, FailureMode, PromptExtractorKind, Threshold
│       ├── extract.rs                           # PromptExtractor: locate latest user turn per format
│       ├── embed.rs                             # Embedder trait + OpenAI-compatible impl
│       ├── store.rs                             # VectorStore trait (query-only), Chunk, RetrievalFilter
│       ├── retrieve.rs                          # Retriever: filter → embed → top-k → gate
│       ├── assemble.rs                          # gated chunks → context block (budget, citations, template)
│       ├── inject.rs                            # inject context into request JSON per mode + format
│       ├── error.rs                             # RagError / EmbedError / StoreError
│       └── driver.rs                            # PDK request-leg glue (on_request only)
└── ai-rag-injector-policy-openai-qdrant/
    ├── definition/                              # gcl.yaml + exchange.json + Makefile
    └── implementation/                          # Cargo.toml + Makefile + src + tests + playground
        └── src/
            ├── lib.rs                            # #[entrypoint] configure → driver::run; PdkQdrantStore
            └── generated/config.rs               # config struct (hand-authored; mirrors gcl.yaml)
```

## 4. Request-Leg Pipeline

```
on_request(req, http_client, auth):
  1. into_headers_body_state().await          # read body + be able to rewrite it
  2. parse JSON                                # non-JSON → forward untouched
  3. extractor.extract(body)                   # latest user turn per wire format; Skip → forward
  4. caller_identity(auth)                     # client_id / principal, or empty
  5. Retriever.retrieve(query, identity):
       build_filter(identity)                  # namespace + metadata + (optional) identity clause
       embedder.embed(query)                   # POST /v1/embeddings
       store.retrieve(vector, top_k, filter)   # POST /collections/{c}/points/search
       gate(chunks)                            # similarityThreshold + minRelevance
  6. chunks empty → stamp x-rag-injected:false + forward
  7. assemble(chunks)                          # token budget, citations, template
  8. inject(body, context, mode, format)       # mutate request JSON
  9. remove_header("content-length"); set_body # MANDATORY content-length strip before rewrite
 10. stamp x-rag-* headers; forward
```

On embedder/vector-store error, `failureMode` decides: `fail_open` forwards the
request untouched; `fail_closed` returns `503` and raises a policy violation.

## 5. Observability Headers

Stamped on the **forwarded request** (visible to the upstream and in gateway
logs), since the policy never touches the response:

| Header | Value |
|---|---|
| `x-rag-injected` | `true` when context was injected, else `false`. |
| `x-rag-namespace` | The configured `namespace`. |
| `x-rag-chunks` | Number of chunks included in the injected block. |

## 6. PDK Notes

- Request-body rewrite uses `RequestState::into_headers_body_state()` +
  `HeadersBodyHandler::set_body`, gated behind the pdk features
  `experimental`, `enable_stop_iteration`, and
  `experimental_disable_body_limit_check`. `content-length` MUST be removed
  before `set_body` or the upstream truncates/rejects the larger body.
- `min-runtime-version` is `1.11.0` (the `enable_stop_iteration` body APIs).
- The `configure` entrypoint takes **no** `DataStorageBuilder` — unlike
  `ai-semantic-cache`, RAG has no platform-KV exact-cache layer.
- Caller identity comes from the `pdk::authentication::Authentication`
  injectable; all fields are `None` unless an upstream auth policy ran.

## 7. Testing

- **Core unit tests** (`cargo test -p ai_rag_injector_core`): pure logic for
  extract, retrieve/gate, assemble, and inject across all six formats.
- **Variant configure-time tests** (`src/tests.rs`, `pdk-unit`): assert
  `configure` accepts well-formed URLs and rejects base URLs that already
  include an appended suffix. These send a **bodyless** request — see
  [`ai-rag-injector-policy-openai-qdrant/docs/agent-notes/pdk-unit-body-rewrite-hang.md`](../ai-rag-injector-policy-openai-qdrant/docs/agent-notes/pdk-unit-body-rewrite-hang.md).
- **Variant integration tests** (`tests/qdrant_local.rs`, `pdk-test` +
  Docker Desktop): seed a document into a real Qdrant container, drive an LLM
  chat request through the gateway, and assert the injected context reached the
  upstream (above threshold) or that the body was left untouched (below
  threshold).
