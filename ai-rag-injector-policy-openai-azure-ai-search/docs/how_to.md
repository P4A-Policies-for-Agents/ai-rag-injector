# How-to — `ai-rag-injector-policy-openai-azure-ai-search`

Worked configuration recipes for the Azure AI Search RAG-injector variant. For
the full parameter table see the [variant README](../README.md); for design see
the [family architecture](../../docs/architecture.md).

## What it does, in one line

On the request leg, embed the caller's latest user turn → retrieve the top
matching chunks from an Azure AI Search index → inject them into the outbound
LLM request. The response is never touched.

## Prerequisite: ingest documents

The policy is **query-only**. Before it can retrieve anything, your pipeline
must push chunks into the index:

1. **Create an index** with a vector field (default `embedding`, `dimensions` =
   `embedder.dimension`), a text field (default `text`), a `namespace` field,
   and any fields you filter on (marked `filterable`).
2. **Chunk** your source documents.
3. **Embed** each chunk with the *same* model you set in `embedder.model`
   (dimension must equal `embedder.dimension` and the index vector field).
4. **Push** documents to the index with `namespace`, the text field, and the
   vector field populated, plus optionally a citation field (default `source`).

Azure AI Search has no local emulator — provision a real service, or use the
fully-mocked playground for a smoke test.

## Recipe 1 — Minimal (OpenAI embedder + Azure AI Search)

```yaml
config:
  namespace: "docs-prod"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-small"
    apiKey: "<openai-key>"
    dimension: 1536
  vectordb:
    endpoint: "https://my-search.search.windows.net"
    indexName: "docs-prod"
    apiKey: "<azure-search-key>"
```

Everything else defaults: `topK=4`, `similarityThreshold=0.75`,
`vectorField=embedding`, `textField=text`, `apiVersion=2024-07-01`,
`injectionMode=system_prepend`, `failureMode=fail_open`.

## Recipe 2 — Azure OpenAI embedder + Azure AI Search

Azure OpenAI uses a **raw key in the `api-key` header** (no `Bearer` scheme)
and a deployment-scoped URL:

```yaml
config:
  namespace: "kb"
  embedder:
    baseUrl: "https://my-aoai.openai.azure.com/openai/deployments/text-embedding-3-large"
    model: "text-embedding-3-large"
    apiKey: "<azure-openai-key>"
    authHeader: "api-key"
    authScheme: ""            # raw key, no Bearer prefix
    dimension: 3072
  vectordb:
    endpoint: "https://my-search.search.windows.net"
    indexName: "kb"
    apiKey: "<azure-search-key>"
    vectorField: "contentVector"
```

## Recipe 3 — Citations + token budget

```yaml
config:
  namespace: "kb"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-large"
    apiKey: "<openai-key>"
    dimension: 3072
  vectordb:
    endpoint: "https://my-search.search.windows.net"
    indexName: "kb"
    apiKey: "<azure-search-key>"
  maxContextTokens: 1500
  citations: true
  citationField: "url"
  injectionMode: "system_message"
```

`system_message` inserts a dedicated system message rather than prepending to
an existing one — cleaner separation of retrieved context from your base system
prompt. `citations: true` appends a `Sources:` list built from each chunk's
`url` field.

## Recipe 4 — Identity-aware retrieval (multi-tenant)

Scope every retrieval to the authenticated caller so tenant A never sees tenant
B's documents. Requires an upstream authentication policy that sets the caller
`client_id`.

```yaml
config:
  namespace: "shared-kb"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { endpoint: "https://my-search.search.windows.net", indexName: "shared-kb", apiKey: "<azure-search-key>" }
  identityFilterField: "tenant"
```

Ingest each chunk with a `filterable` `tenant` field equal to the caller's
`client_id`. If a request arrives with no caller identity, retrieval is
**skipped** (nothing injected) rather than falling back to an unscoped search —
a deliberate fail-safe.

## Recipe 5 — Strict relevance (don't inject weak context)

```yaml
config:
  namespace: "docs"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { endpoint: "https://my-search.search.windows.net", indexName: "docs", apiKey: "<azure-search-key>" }
  similarityThreshold: 1.2    # drop any chunk scoring below 1.2
  minRelevance: 1.5           # inject nothing unless the BEST chunk clears 1.5
```

`similarityThreshold` prunes weak chunks individually; `minRelevance` is a
whole-set gate — if even the top chunk is mediocre, the request is forwarded
with no context at all (`x-rag-injected: false`).

> **Azure scores are not 0..1.** `@search.score` is a reranked relevance score
> (BM25 + vector + optional semantic) and routinely exceeds `1.0`. Start with
> `injectionMode: off` (diagnostic mode below), observe the real score
> distribution in the logs, then set thresholds accordingly — the `0.75`
> default is a placeholder, not a cosine floor.

## Recipe 6 — Non-OpenAI LLM wire formats

The `promptExtractor` selects where the latest user turn is read from and where
context is injected:

| Provider | `promptExtractor` | Notes |
|---|---|---|
| OpenAI / Azure OpenAI / vLLM / most | `openai` | `messages[]` with roles. |
| Anthropic Messages API | `anthropic` | `system` is a top-level string; system-mode injection writes there. |
| Cohere Chat | `cohere` | `message` + `preamble`; user-prepend uses `message`, else `preamble`. |
| Mistral | `mistral` | Delegates to the OpenAI shape. |
| Amazon Bedrock | `bedrock` | Converse `messages[]`/`system[]`, or `inputText`/`prompt`. |
| Google Vertex | `vertex` | `contents[]`/`systemInstruction`. |

The embedder is always OpenAI-compatible regardless of the LLM wire format —
`promptExtractor` only governs request-body parsing/injection.

## Diagnostic mode

Set `injectionMode: off` to run retrieval and scoring **without** mutating the
request body. The policy still emits `x-rag-injected` / `x-rag-namespace` /
`x-rag-chunks` headers, so you can observe Azure's `@search.score` distribution
and tune `similarityThreshold` / `minRelevance` against real traffic before
enabling injection. This is the recommended first step on Azure, whose scores
are not bounded to 0..1.

## Verifying

```sh
curl -sS -X POST https://<your-api>/v1/chat/completions \
  -H 'Content-Type: application/json' \
  -d '{"model":"gpt-4o-mini","messages":[{"role":"user","content":"<a question your docs answer>"}]}' \
  -i
```

Inspect gateway logs for the `x-rag-*` request headers and the structured
`inject` / `no-context` log line. See the README
[Troubleshooting](../README.md#troubleshooting) table when `x-rag-injected` is
always `false`.
