# How-to — `ai-rag-injector-policy-openai-pinecone`

Worked configuration recipes for the Pinecone RAG-injector variant. For the
full parameter table see the [variant README](../README.md); for design see the
[family architecture](../../docs/architecture.md).

## What it does, in one line

On the request leg, embed the caller's latest user turn → retrieve the top
matching chunks from a Pinecone index → inject them into the outbound LLM
request. The response is never touched.

## Prerequisite: ingest documents

The policy is **query-only**. Before it can retrieve anything, your pipeline
must upsert chunks into the index:

1. **Chunk** your source documents.
2. **Embed** each chunk with the *same* model you set in `embedder.model`
   (dimension must equal `embedder.dimension` and the Pinecone index dimension).
3. **Upsert** to Pinecone with metadata carrying:
   - a `namespace` field matching the policy's `namespace`,
   - a `text` field (or your `vectordb.textField`) with the chunk text,
   - optionally a citation field (default `source`) and any fields you filter on.

Pinecone filters metadata natively, so no explicit index step is needed (unlike
Qdrant). The playground's `init-pinecone.sh` does all of this for a couple of
sample chunks — read it as a template for your own ingestion.

## Recipe 1 — Minimal (OpenAI + Pinecone serverless)

```yaml
config:
  namespace: "docs-prod"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-small"
    apiKey: "<openai-key>"
    dimension: 1536
  vectordb:
    indexHost: "https://docs-abc123.svc.aped-4627-b74a.pinecone.io"
    apiKey: "<pinecone-key>"
```

Everything else defaults: `topK=4`, `similarityThreshold=0.75`,
`injectionMode=system_prepend`, `failureMode=fail_open`.

## Recipe 2 — Citations + token budget

```yaml
config:
  namespace: "kb"
  embedder:
    baseUrl: "https://api.openai.com/v1"
    model: "text-embedding-3-large"
    apiKey: "<openai-key>"
    dimension: 3072
  vectordb:
    indexHost: "https://kb-abc123.svc.aped-4627-b74a.pinecone.io"
    apiKey: "<pinecone-key>"
  maxContextTokens: 1500
  citations: true
  citationField: "url"
  injectionMode: "system_message"
```

`system_message` inserts a dedicated system message rather than prepending to
an existing one — cleaner separation of retrieved context from your base
system prompt. `citations: true` appends a `Sources:` list built from each
chunk's `url` metadata.

## Recipe 3 — Identity-aware retrieval (multi-tenant)

Scope every retrieval to the authenticated caller so tenant A never sees tenant
B's documents. Requires an upstream authentication policy that sets the caller
`client_id`.

```yaml
config:
  namespace: "shared-kb"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { indexHost: "https://shared-abc.svc.<region>.pinecone.io", apiKey: "<pinecone-key>" }
  identityFilterField: "tenant"
```

Ingest each chunk with a `tenant` metadata field equal to the caller's
`client_id`. If a request arrives with no caller identity, retrieval is
**skipped** (nothing injected) rather than falling back to an unscoped search —
a deliberate fail-safe.

## Recipe 4 — Strict relevance (don't inject weak context)

```yaml
config:
  namespace: "docs"
  embedder: { baseUrl: "https://api.openai.com/v1", model: "text-embedding-3-small", apiKey: "<key>", dimension: 1536 }
  vectordb: { indexHost: "https://docs-abc.svc.<region>.pinecone.io", apiKey: "<pinecone-key>" }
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
