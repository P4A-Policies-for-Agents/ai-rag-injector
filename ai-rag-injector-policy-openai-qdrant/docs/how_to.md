# How-to — `ai-rag-injector-policy-openai-qdrant`

Worked configuration recipes for the Qdrant RAG-injector variant. For the full
parameter table see the [variant README](../README.md); for design see the
[family architecture](../../docs/architecture.md).

## What it does, in one line

On the request leg, embed the caller's latest user turn → retrieve the top
matching chunks from a Qdrant collection → inject them into the outbound LLM
request. The response is never touched.

## Prerequisite: ingest documents

The policy is **query-only**. Before it can retrieve anything, your pipeline
must upsert chunks into the collection:

1. **Chunk** your source documents.
2. **Embed** each chunk with the *same* model you set in `embedder.model`
   (dimension must equal `embedder.dimension` and the collection vector size).
3. **Upsert** to Qdrant with a payload carrying:
   - a `namespace` field matching the policy's `namespace`,
   - a `text` field (or your `vectordb.textField`) with the chunk text,
   - optionally a citation field (default `source`) and any fields you filter on.
4. **Index** each filtered payload field as `keyword` (`namespace`, any
   `metadataFilters` field, the `identityFilterField`).

The playground's `init-qdrant.sh` does all of this for a couple of sample
chunks — read it as a template for your own ingestion.

## Recipe 1 — Minimal (OpenAI + local Qdrant)

```yaml
config:
  namespace: "docs-prod"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-small"
    apiKey: "<openai-key>"
    dimension: 1536
  vectordb:
    baseUrl: "http://qdrant:6333"
    collection: "docs-prod"
```

Everything else defaults: `topK=4`, `similarityThreshold=0.75`,
`injectionMode=system_prepend`, `failureMode=fail_open`.

## Recipe 2 — Qdrant Cloud + citations + token budget

```yaml
config:
  namespace: "kb"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-large"
    apiKey: "<openai-key>"
    dimension: 3072
  vectordb:
    baseUrl: "https://<cluster>.<region>.aws.cloud.qdrant.io:6333"
    collection: "kb"
    apiKey: "<qdrant-cloud-key>"
  maxContextTokens: 1500
  citations: true
  citationField: "url"
  injectionMode: "system_message"
```

`system_message` inserts a dedicated system message rather than prepending to
an existing one — cleaner separation of retrieved context from your base
system prompt. `citations: true` appends a `Sources:` list built from each
chunk's `url` payload.

## Recipe 3 — Identity-aware retrieval (multi-tenant)

Scope every retrieval to the authenticated caller so tenant A never sees tenant
B's documents. Requires an upstream authentication policy that sets the caller
`client_id`.

```yaml
config:
  namespace: "shared-kb"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { baseUrl: "http://qdrant:6333", collection: "shared-kb" }
  identityFilterField: "tenant"
```

Ingest each chunk with a `tenant` payload equal to the caller's `client_id`,
and index `tenant` as `keyword`. If a request arrives with no caller identity,
retrieval is **skipped** (nothing injected) rather than falling back to an
unscoped search — a deliberate fail-safe.

## Recipe 4 — Strict relevance (don't inject weak context)

```yaml
config:
  namespace: "docs"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { baseUrl: "http://qdrant:6333", collection: "docs" }
  similarityThreshold: 0.80   # drop any chunk below 0.80
  minRelevance: 0.85          # inject nothing unless the BEST chunk clears 0.85
```

`similarityThreshold` prunes weak chunks individually; `minRelevance` is a
whole-set gate — if even the top chunk is mediocre, the request is forwarded
with no context at all (`x-rag-injected: false`).

## Recipe 5 — Non-OpenAI wire formats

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
`x-rag-chunks` headers, so you can tune `similarityThreshold` / `minRelevance`
against real traffic before enabling injection.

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
