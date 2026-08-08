// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.
//
// Integration tests that exercise the Qdrant RAG-injector variant against a
// real Qdrant OSS container (`qdrant/qdrant:latest`) instead of canned
// httpmock responses. Asserts the request-leg behavior end-to-end:
//
//   - a seeded document above the similarity threshold is retrieved and its
//     text is injected into the OUTBOUND request body the upstream receives,
//     with the `x-rag-injected: true` observability header;
//   - a seeded document below the threshold clears nothing, so the upstream
//     receives the ORIGINAL body untouched and `x-rag-injected: false`.
//
// The RAG injector is request-leg-only: it never writes to Qdrant and never
// touches the response. Documents are therefore pre-seeded via the harness's
// `seed_doc` (standing in for an out-of-band ingestion pipeline). Assertions
// run against what the UPSTREAM mock received, since the injected context and
// `x-rag-*` headers travel on the forwarded request, not the response.
//
// **Prerequisite: Docker Desktop** (mac/Windows). The gateway inside the
// pdk-test composite reaches the host-side Qdrant container via Docker
// Desktop's auto-resolved `host.docker.internal`. On plain Linux Docker the
// gateway would need `--add-host=host.docker.internal:host-gateway`, which
// `pdk-test` doesn't currently expose.
//
// Run with: `make test` (or `cargo test --test qdrant_local`).

mod common;

use common::qdrant_local as qd;
use common::*;
use httpmock::MockServer;
use pdk_test::services::flex::{ApiConfig, Flex, FlexConfig, PolicyConfig};
use pdk_test::services::httpmock::{HttpMock, HttpMockConfig};
use pdk_test::{pdk_test, TestComposite};
use serde_json::json;

const COLLECTION: &str = "ai-rag-injector-test";
const DIMENSION: u32 = 3;

// A distinctive phrase that only appears in the seeded document, so
// asserting the upstream body contains it proves the context was injected.
const DOC_TEXT: &str =
    "Omni Gateway RAG injector adds retrieved context on the request leg only.";
const DOC_SOURCE: &str = "rag-how-to.md";

#[pdk_test]
async fn seeded_doc_above_threshold_is_injected() -> anyhow::Result<()> {
    let namespace = "qd-rag-ns";
    let _qdrant = qd::QdrantLocal::start()?;
    qd::wait_ready().await?;
    qd::create_collection(COLLECTION, DIMENSION).await?;
    qd::create_keyword_index(COLLECTION, "namespace").await?;

    // Seed a document whose stored vector is identical to what the mock
    // embedder returns ([0.1, 0.2, 0.3]) → cosine 1.0, well above the 0.75
    // threshold, so it is retrieved and injected.
    qd::seed_doc(
        COLLECTION,
        1,
        namespace,
        vec![0.1, 0.2, 0.3],
        DOC_TEXT,
        DOC_SOURCE,
        json!({}),
    )
    .await?;

    let httpmock_config = HttpMockConfig::builder()
        .port(80)
        .version("latest")
        .hostname("backend")
        .build();

    let policy_config = PolicyConfig::builder()
        .name(POLICY_NAME)
        .configuration(json!({
            "namespace": namespace,
            "embedder": {
                "baseUrl": "http://backend:80/v1",
                "model": "text-embedding-3-small",
                "apiKey": "sk-test",
                "dimension": DIMENSION,
                "timeoutMs": 5000
            },
            "vectordb": {
                "baseUrl": qd::BASE_URL_FOR_FLEX,
                "collection": COLLECTION,
                "textField": "text",
                "timeoutMs": 5000
            },
            "topK": 4,
            "similarityThreshold": 0.75,
            "minRelevance": 0.0,
            "maxContextTokens": 0,
            "injectionMode": "system_prepend",
            "citations": true,
            "citationField": "source",
            "promptExtractor": "openai",
            "failureMode": "fail_open"
        }))
        .build();

    let api_config = ApiConfig::builder()
        .name("llm-api")
        .port(8385)
        .path("/")
        .upstream(&httpmock_config)
        .policies([policy_config])
        .build();

    let flex_config = FlexConfig::builder()
        .version("1.11.0")
        .hostname("local-flex-rag-qd")
        .with_api(api_config)
        .config_mounts([(POLICY_DIR, "policy"), (COMMON_CONFIG_DIR, "common")])
        .build();

    let composite = TestComposite::builder()
        .with_service(flex_config)
        .with_service(httpmock_config)
        .build()
        .await?;

    let flex: Flex = composite.service()?;
    let api_url = flex.external_url(8385).unwrap();
    let backend: HttpMock = composite.service()?;
    let mock_server = MockServer::connect_async(backend.socket()).await;

    let prompt = "how does the rag injector work";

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
async fn seeded_doc_below_threshold_leaves_body_untouched() -> anyhow::Result<()> {
    let namespace = "qd-rag-ns-miss";
    let _qdrant = qd::QdrantLocal::start()?;
    qd::wait_ready().await?;
    qd::create_collection(COLLECTION, DIMENSION).await?;
    qd::create_keyword_index(COLLECTION, "namespace").await?;

    // Seed a document whose stored vector is nearly orthogonal to the mock
    // embedding ([0.1, 0.2, 0.3]): cosine ≈ 0.27, below the 0.75 threshold,
    // so the whole result set is gated out and nothing is injected.
    qd::seed_doc(
        COLLECTION,
        1,
        namespace,
        vec![1.0, 0.0, 0.0],
        DOC_TEXT,
        DOC_SOURCE,
        json!({}),
    )
    .await?;

    let httpmock_config = HttpMockConfig::builder()
        .port(80)
        .version("latest")
        .hostname("backend")
        .build();

    let policy_config = PolicyConfig::builder()
        .name(POLICY_NAME)
        .configuration(json!({
            "namespace": namespace,
            "embedder": {
                "baseUrl": "http://backend:80/v1",
                "model": "text-embedding-3-small",
                "apiKey": "sk-test",
                "dimension": DIMENSION,
                "timeoutMs": 5000
            },
            "vectordb": {
                "baseUrl": qd::BASE_URL_FOR_FLEX,
                "collection": COLLECTION,
                "textField": "text",
                "timeoutMs": 5000
            },
            "topK": 4,
            "similarityThreshold": 0.75,
            "minRelevance": 0.0,
            "maxContextTokens": 0,
            "injectionMode": "system_prepend",
            "citations": false,
            "citationField": "source",
            "promptExtractor": "openai",
            "failureMode": "fail_open"
        }))
        .build();

    let api_config = ApiConfig::builder()
        .name("llm-api")
        .port(8386)
        .path("/")
        .upstream(&httpmock_config)
        .policies([policy_config])
        .build();

    let flex_config = FlexConfig::builder()
        .version("1.11.0")
        .hostname("local-flex-rag-qd-miss")
        .with_api(api_config)
        .config_mounts([(POLICY_DIR, "policy"), (COMMON_CONFIG_DIR, "common")])
        .build();

    let composite = TestComposite::builder()
        .with_service(flex_config)
        .with_service(httpmock_config)
        .build()
        .await?;

    let flex: Flex = composite.service()?;
    let api_url = flex.external_url(8386).unwrap();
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
