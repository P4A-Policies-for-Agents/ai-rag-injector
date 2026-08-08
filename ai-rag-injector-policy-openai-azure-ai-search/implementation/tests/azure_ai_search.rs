// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.
//
// Integration tests that exercise the Azure AI Search RAG-injector variant.
// Azure AI Search ships no local emulator, so the search REST surface is
// mocked on the same httpmock backend as the embedder and the upstream LLM
// (three distinct paths). This is fully deterministic: the mock returns the
// exact `@search.score` each case needs, so the gating logic is exercised
// without a real vector store.
//
// Asserts the request-leg behavior end-to-end:
//   - a document scored above the similarity threshold is retrieved and its
//     text is injected into the OUTBOUND request body the upstream receives,
//     with the `x-rag-injected: true` observability header;
//   - a document scored below the threshold clears nothing, so the upstream
//     receives the ORIGINAL body untouched and `x-rag-injected: false`.
//
// The RAG injector is request-leg-only: it never writes to the index and
// never touches the response. Assertions run against what the UPSTREAM mock
// received, since the injected context and `x-rag-*` headers travel on the
// forwarded request, not the response.
//
// Run with: `make test` (or `cargo test --test azure_ai_search`).

mod common;

use common::*;
use httpmock::MockServer;
use pdk_test::services::flex::{ApiConfig, Flex, FlexConfig, PolicyConfig};
use pdk_test::services::httpmock::{HttpMock, HttpMockConfig};
use pdk_test::{pdk_test, TestComposite};
use serde_json::json;

const INDEX: &str = "ai-rag-injector-test";
const DIMENSION: u32 = 3;

// A distinctive phrase that only appears in the "seeded" document, so
// asserting the upstream body contains it proves the context was injected.
const DOC_TEXT: &str =
    "Omni Gateway RAG injector adds retrieved context on the request leg only.";
const DOC_SOURCE: &str = "rag-how-to.md";

fn policy_configuration(namespace: &str, citations: bool) -> serde_json::Value {
    json!({
        "namespace": namespace,
        "embedder": {
            "baseUrl": "http://backend:80/v1",
            "model": "text-embedding-3-small",
            "apiKey": "sk-test",
            "dimension": DIMENSION,
            "timeoutMs": 5000
        },
        "vectordb": {
            // Azure endpoint = the httpmock backend service root; the store
            // appends /indexes/<index>/docs/search?api-version=...
            "endpoint": "http://backend:80",
            "indexName": INDEX,
            "vectorField": "embedding",
            "textField": "text",
            "apiKey": "az-test",
            "apiVersion": "2024-07-01",
            "timeoutMs": 5000
        },
        "topK": 4,
        "similarityThreshold": 0.75,
        "minRelevance": 0.0,
        "maxContextTokens": 0,
        "injectionMode": "system_prepend",
        "citations": citations,
        "citationField": "source",
        "promptExtractor": "openai",
        "failureMode": "fail_open"
    })
}

#[pdk_test]
async fn scored_above_threshold_is_injected() -> anyhow::Result<()> {
    let namespace = "az-rag-ns";

    let httpmock_config = HttpMockConfig::builder()
        .port(80)
        .version("latest")
        .hostname("backend")
        .build();

    let policy_config = PolicyConfig::builder()
        .name(POLICY_NAME)
        .configuration(policy_configuration(namespace, true))
        .build();

    let api_config = ApiConfig::builder()
        .name("llm-api")
        .port(8389)
        .path("/")
        .upstream(&httpmock_config)
        .policies([policy_config])
        .build();

    let flex_config = FlexConfig::builder()
        .version("1.11.0")
        .hostname("local-flex-rag-az")
        .with_api(api_config)
        .config_mounts([(POLICY_DIR, "policy"), (COMMON_CONFIG_DIR, "common")])
        .build();

    let composite = TestComposite::builder()
        .with_service(flex_config)
        .with_service(httpmock_config)
        .build()
        .await?;

    let flex: Flex = composite.service()?;
    let api_url = flex.external_url(8389).unwrap();
    let backend: HttpMock = composite.service()?;
    let mock_server = MockServer::connect_async(backend.socket()).await;

    let prompt = "how does the rag injector work";

    // Embedder mock.
    mock_server
        .mock_async(|when, then| {
            when.method("POST").path("/v1/embeddings").body_contains(prompt);
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "object": "list",
                    "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3]}],
                    "usage": {"prompt_tokens": 1, "total_tokens": 1}
                }).to_string());
        })
        .await;

    // Azure AI Search mock: return one doc scored 0.95 (> 0.75 threshold).
    mock_server
        .mock_async(|when, then| {
            when.method("POST")
                .path(format!("/indexes/{INDEX}/docs/search"));
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "value": [{
                        "@search.score": 0.95,
                        "id": "doc-1",
                        "namespace": namespace,
                        "text": DOC_TEXT,
                        "source": DOC_SOURCE
                    }]
                }).to_string());
        })
        .await;

    // Upstream chat completions matches ONLY when the forwarded body carries
    // the injected document text and the observability header is `true`.
    let upstream_with_context = mock_server
        .mock_async(|when, then| {
            when.method("POST")
                .path("/v1/chat/completions")
                .header("x-rag-injected", "true")
                .body_contains(DOC_TEXT);
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "id": "chatcmpl-rag",
                    "choices": [{"message": {"content": "answer"}}],
                    "usage": {"total_tokens": 9}
                }).to_string());
        })
        .await;

    let resp = reqwest::Client::new()
        .post(format!("{api_url}/v1/chat/completions"))
        .header("Content-Type", "application/json")
        .body(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": prompt}]
        }).to_string())
        .send()
        .await?;

    assert_eq!(resp.status(), 200, "expected the context-injected request to reach upstream and succeed");
    upstream_with_context.assert_hits_async(1).await;

    drop(composite);
    Ok(())
}

#[pdk_test]
async fn scored_below_threshold_leaves_body_untouched() -> anyhow::Result<()> {
    let namespace = "az-rag-ns-miss";

    let httpmock_config = HttpMockConfig::builder()
        .port(80)
        .version("latest")
        .hostname("backend")
        .build();

    let policy_config = PolicyConfig::builder()
        .name(POLICY_NAME)
        .configuration(policy_configuration(namespace, false))
        .build();

    let api_config = ApiConfig::builder()
        .name("llm-api")
        .port(8390)
        .path("/")
        .upstream(&httpmock_config)
        .policies([policy_config])
        .build();

    let flex_config = FlexConfig::builder()
        .version("1.11.0")
        .hostname("local-flex-rag-az-miss")
        .with_api(api_config)
        .config_mounts([(POLICY_DIR, "policy"), (COMMON_CONFIG_DIR, "common")])
        .build();

    let composite = TestComposite::builder()
        .with_service(flex_config)
        .with_service(httpmock_config)
        .build()
        .await?;

    let flex: Flex = composite.service()?;
    let api_url = flex.external_url(8390).unwrap();
    let backend: HttpMock = composite.service()?;
    let mock_server = MockServer::connect_async(backend.socket()).await;

    let prompt = "unrelated question with no matching context";

    mock_server
        .mock_async(|when, then| {
            when.method("POST").path("/v1/embeddings").body_contains(prompt);
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "object": "list",
                    "model": "text-embedding-3-small",
                    "data": [{"object": "embedding", "index": 0, "embedding": [0.1, 0.2, 0.3]}],
                    "usage": {"prompt_tokens": 1, "total_tokens": 1}
                }).to_string());
        })
        .await;

    // Azure AI Search mock: return one doc scored 0.30 (< 0.75 threshold),
    // so the whole result set is gated out and nothing is injected.
    mock_server
        .mock_async(|when, then| {
            when.method("POST")
                .path(format!("/indexes/{INDEX}/docs/search"));
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "value": [{
                        "@search.score": 0.30,
                        "id": "doc-1",
                        "namespace": namespace,
                        "text": DOC_TEXT,
                        "source": DOC_SOURCE
                    }]
                }).to_string());
        })
        .await;

    // Upstream must receive the ORIGINAL body: the doc text must be absent
    // and the header must read `false`.
    let upstream_untouched = mock_server
        .mock_async(|when, then| {
            when.method("POST")
                .path("/v1/chat/completions")
                .header("x-rag-injected", "false");
            then.status(200)
                .header("Content-Type", "application/json")
                .body(json!({
                    "id": "chatcmpl-rag-miss",
                    "choices": [{"message": {"content": "answer"}}],
                    "usage": {"total_tokens": 9}
                }).to_string());
        })
        .await;

    // A guard mock: if the doc text ever leaks into the forwarded body, this
    // higher-specificity matcher fires and we can detect the false injection.
    let leaked_context = mock_server
        .mock_async(|when, then| {
            when.method("POST")
                .path("/v1/chat/completions")
                .body_contains(DOC_TEXT);
            then.status(599).body("context leaked into an unmatched request");
        })
        .await;

    let resp = reqwest::Client::new()
        .post(format!("{api_url}/v1/chat/completions"))
        .header("Content-Type", "application/json")
        .body(json!({
            "model": "gpt-4o-mini",
            "messages": [{"role": "user", "content": prompt}]
        }).to_string())
        .send()
        .await?;

    assert_eq!(resp.status(), 200);
    upstream_untouched.assert_hits_async(1).await;
    leaked_context.assert_hits_async(0).await;

    drop(composite);
    Ok(())
}
