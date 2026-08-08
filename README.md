# AI RAG Injector Policy Family

Gateway-side **Retrieval-Augmented Generation**. On the request leg the policy
embeds the caller's latest user turn, retrieves the most relevant document
chunks from a vector store, assembles a context block, and injects it into the
outbound LLM request — no application code, no SDK, no change to the model
provider. The **response leg is never touched**, so token streaming back to the
client is completely unaffected.

See [docs/architecture.md](./docs/architecture.md) for the design.

## Why at the gateway

- **One integration point.** Every API/agent behind the gateway gets RAG
  without embedding a retrieval client in each app.
- **Centralized governance.** Namespace isolation, identity-aware retrieval,
  relevance gating, and a token budget are enforced uniformly at the boundary.
- **Provider-agnostic.** Works across six LLM wire formats (OpenAI, Anthropic,
  Cohere, Mistral, Bedrock, Vertex) — the same policy fronts any of them.
- **Streaming-safe.** Because retrieval and injection happen entirely on the
  request leg, the upstream response (including SSE token streams) flows back
  untouched.

## Variants

| Variant | Embedder | Vector store | Local dev | Status |
|---|---|---|---|---|
| [`ai-rag-injector-policy-openai-qdrant`](./ai-rag-injector-policy-openai-qdrant/) | OpenAI-compatible (`/v1/embeddings`) | Qdrant (OSS or Cloud) | Qdrant OSS in Docker | shipped |
| [`ai-rag-injector-policy-openai-pinecone`](./ai-rag-injector-policy-openai-pinecone/) | OpenAI-compatible | Pinecone (serverless REST) | Pinecone Local emulator | shipped |
| [`ai-rag-injector-policy-openai-azure-ai-search`](./ai-rag-injector-policy-openai-azure-ai-search/) | OpenAI-compatible | Azure AI Search | MockServer (no local emulator from Azure) | shipped |

All variants share the `ai-rag-injector-core` crate (retrieval → assembly →
injection logic and the PDK request-leg driver); each variant crate wires an
embedder and a vector-store client to the core.

## Retrieval is query-only

The injector **never writes** to the vector store. Document chunks must be
ingested out-of-band by your own pipeline (chunk → embed → upsert), with a
`namespace` payload field matching the policy's configured `namespace` and a
text payload field (default `text`). The variant playgrounds ship a seed
script that stands in for that pipeline for local trials.

## Prerequisites

- **Docker Desktop** (mac/Windows). The Qdrant and Pinecone integration tests
  run a host-side vector-DB container (`qdrant`, `pinecone-local`) alongside the
  `pdk-test` composite and rely on Docker Desktop's auto-resolved
  `host.docker.internal` for the gateway container to reach it. Plain Linux
  Docker is **not supported** for these tests because `pdk-test` does not expose
  a way to add `--add-host=host.docker.internal:host-gateway` to the gateway
  container. The Azure AI Search variant has no local emulator, so its
  integration test mocks the Azure Search REST surface on the `pdk-test`
  httpmock backend — no extra container.
- `cargo-anypoint` 1.8.0 (installed via `make setup`).
- `anypoint-cli-v4` for `make test` (installs the wasm into `policies_config/`
  so the gateway can load it).

## Build

Always go through `make` — the Makefile fans out to each `definition/` and
`implementation/` sub-Makefile, the standard layout for split-model PDK
policies.

```sh
cd ai-rag-injector
make setup                  # one-time: install cargo-anypoint
make build                  # build all definitions + implementations (wasm)
make test                   # core unit tests + implementation integration tests
make implementations-build  # only the wasm artifacts
make definitions-build      # only the policy definitions
make help                   # list all targets
```

## License

Apache 2.0. See [`LICENSE`](./LICENSE).
