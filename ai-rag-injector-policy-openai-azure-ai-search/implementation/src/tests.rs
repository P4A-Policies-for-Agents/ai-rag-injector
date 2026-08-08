// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.
//
// pdk-unit tests for the openai-azure-ai-search variant. Configure-time
// validation only; the full retrieve → assemble → inject lifecycle is
// exercised in `tests/azure_ai_search.rs` (MockServer standing in for the
// Azure AI Search REST surface, since Azure ships no local emulator) plus
// the embedder + LLM backend.

#[cfg(test)]
mod tests {
    use pdk_unit::{UnitHttpRequest, UnitHttpResponse, UnitTestBuilder};
    use serde_json::json;

    fn cfg(base_url: &str, endpoint: &str) -> String {
        json!({
            "namespace": "test-ns",
            "embedder": {
                "baseUrl": base_url,
                "model": "text-embedding-3-small",
                "apiKey": "sk-test",
                "dimension": 3,
                "timeoutMs": 5000
            },
            "vectordb": {
                "endpoint": endpoint,
                "indexName": "test-index",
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
            "citations": false,
            "promptExtractor": "openai",
            "failureMode": "fail_open"
        })
        .to_string()
    }

    // These are CONFIGURE-TIME tests: they assert whether `configure`
    // accepts or rejects a config, nothing about the request lifecycle.
    //
    // The driver rewrites the request body via `into_headers_body_state()`
    // (gated behind `enable_stop_iteration`), which pauses headers and waits
    // for a body event. The `pdk-unit` poll loop does not drive that
    // headers-pause/resume to completion, so a request carrying a body would
    // hang forever here. We therefore send a **bodyless** request: with no
    // body, `HeadersBodyExchange::new` returns early without pausing, the
    // filter sees an empty (non-JSON) body and forwards untouched, and the
    // backend's 200 flows back — proving `configure` succeeded. The full
    // retrieve → assemble → inject lifecycle (which needs a body) is covered
    // in `tests/azure_ai_search.rs` against a MockServer Azure surface.
    fn run(config: &str) -> UnitHttpResponse {
        let mut tester = UnitTestBuilder::default()
            .with_config(config)
            .with_backend(
                UnitHttpResponse::new(200)
                    .with_header("content-type", "application/json")
                    .with_body(r#"{"ok":true}"#),
            )
            .with_entrypoint(crate::configure);
        tester.request(
            UnitHttpRequest::post()
                .with_path("/v1/chat/completions")
                .with_header("content-type", "application/json"),
        )
    }

    #[test]
    fn configure_accepts_well_formed_urls() {
        let response = run(&cfg(
            "https://api.openai.com/v1",
            "https://my-svc.search.windows.net",
        ));
        assert_eq!(response.status_code(), 200);
    }

    #[test]
    fn configure_rejects_baseurl_ending_in_embeddings() {
        let response = run(&cfg(
            "https://api.openai.com/v1/embeddings",
            "https://my-svc.search.windows.net",
        ));
        assert_ne!(
            response.status_code(),
            200,
            "embedder.baseUrl ending in `/embeddings` must fail policy init"
        );
    }

    #[test]
    fn configure_rejects_endpoint_ending_in_indexes() {
        let response = run(&cfg(
            "https://api.openai.com/v1",
            "https://my-svc.search.windows.net/indexes",
        ));
        assert_ne!(
            response.status_code(),
            200,
            "vectordb.endpoint ending in `/indexes` must fail policy init"
        );
    }

    #[test]
    fn configure_rejects_endpoint_ending_in_docs() {
        let response = run(&cfg(
            "https://api.openai.com/v1",
            "https://my-svc.search.windows.net/docs",
        ));
        assert_ne!(
            response.status_code(),
            200,
            "vectordb.endpoint ending in `/docs` must fail policy init"
        );
    }
}
