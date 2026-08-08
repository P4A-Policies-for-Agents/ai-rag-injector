// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! ai-rag-injector-policy-openai-azure-ai-search — variant binary.
//!
//! All shared lifecycle plumbing (the request filter, query extraction,
//! retrieval gating, context assembly, injection, header stamping, and the
//! OpenAI-compatible embedder) lives in `ai_rag_injector_core::driver`.
//! This crate ships only:
//! - `PdkAzureAiSearchStore`: a query-only PDK-flavored `VectorStore`
//!   targeting the Azure AI Search vector query API
//!   (`POST /indexes/<index>/docs/search?api-version=…` with `vectorQueries`
//!   and an OData `$filter`).
//! - `#[entrypoint]` that wires the generated `Config` into `driver::run`.

mod generated;

#[cfg(test)]
mod tests;

use crate::generated::config::{
    Config, EmbedderConfig as GenEmbedder, VectordbConfig as GenStore,
};
use ai_rag_injector_core::{
    driver::{self, DriverConfig},
    embed::{Embedder, PdkOpenAICompatibleEmbedder},
    error::StoreError,
    store::{Chunk, RetrievalFilter, VectorStore},
};
use anyhow::Result;
use async_trait::async_trait;
use pdk::hl::*;
use pdk::policy_violation::PolicyViolations;
use std::rc::Rc;
use std::time::Duration;

const POLICY_NAME: &str = "ai-rag-injector-policy-openai-azure-ai-search";
const DEFAULT_TEXT_FIELD: &str = "text";
const DEFAULT_VECTOR_FIELD: &str = "embedding";
const DEFAULT_API_VERSION: &str = "2024-07-01";

#[entrypoint]
async fn configure(
    launcher: Launcher,
    Configuration(bytes): Configuration,
    policy_violations: PolicyViolations,
) -> Result<()> {
    let cfg: Config = serde_json::from_slice(&bytes)?;
    driver::reject_service_path_with_suffix(
        "embedder.baseUrl",
        cfg.embedder.base_url.uri().path(),
        &["/embeddings", "/v1/embeddings"],
    )?;
    // endpoint must be the service root; the store appends
    // /indexes/<name>/docs/... so an endpoint carrying /indexes or /docs
    // would produce a doubled segment.
    driver::reject_service_path_with_suffix(
        "vectordb.endpoint",
        cfg.vectordb.endpoint.uri().path(),
        &["/indexes", "/docs"],
    )?;
    let driver_cfg = build_driver_config(&cfg);
    let embedder_factory = build_embedder_factory(cfg.embedder.clone());
    let store_factory = build_store_factory(cfg.vectordb.clone());
    driver::run(
        launcher,
        driver_cfg,
        policy_violations,
        embedder_factory,
        store_factory,
    )
    .await
}

fn build_driver_config(cfg: &Config) -> DriverConfig {
    DriverConfig {
        policy_name: POLICY_NAME,
        namespace: cfg.namespace.clone(),
        top_k: cfg.top_k.unwrap_or(4) as usize,
        similarity_threshold: cfg.similarity_threshold.unwrap_or(0.75) as f32,
        min_relevance: cfg.min_relevance.unwrap_or(0.0) as f32,
        metadata_filters: cfg
            .metadata_filters
            .clone()
            .unwrap_or_default()
            .into_iter()
            .map(|m| (m.field, m.value))
            .collect(),
        identity_filter_field: cfg.identity_filter_field.clone(),
        max_context_tokens: cfg.max_context_tokens.unwrap_or(0).max(0) as usize,
        context_template: cfg.context_template.clone(),
        citations: cfg.citations.unwrap_or(false),
        citation_field: cfg
            .citation_field
            .clone()
            .unwrap_or_else(|| "source".to_string()),
        injection_mode: cfg
            .injection_mode
            .clone()
            .unwrap_or_else(|| "system_prepend".to_string()),
        prompt_extractor: cfg
            .prompt_extractor
            .clone()
            .unwrap_or_else(|| "openai".to_string()),
        failure_mode: cfg
            .failure_mode
            .clone()
            .unwrap_or_else(|| "fail_open".to_string()),
    }
}

fn build_embedder_factory(emb: GenEmbedder) -> driver::EmbedderFactory {
    Rc::new(move |http: Rc<HttpClient>| -> Rc<dyn Embedder> {
        Rc::new(PdkOpenAICompatibleEmbedder::new(
            emb.base_url.clone(),
            emb.model.clone(),
            emb.api_key.clone(),
            emb.auth_header.clone().unwrap_or_else(|| "Authorization".into()),
            emb.auth_scheme.clone().unwrap_or_else(|| "Bearer".into()),
            emb.dimension as usize,
            emb.timeout_ms.unwrap_or(5000) as u64,
            http,
        ))
    })
}

fn build_store_factory(store_cfg: GenStore) -> driver::StoreFactory {
    Rc::new(move |http: Rc<HttpClient>| -> Rc<dyn VectorStore> {
        Rc::new(PdkAzureAiSearchStore::new(store_cfg.clone(), http))
    })
}

// =====================================================================
// PDK-flavored Azure AI Search store (query-only, vector search API)
// =====================================================================
//
// Endpoint surface (Azure AI Search REST):
//   POST {endpoint}/indexes/{index}/docs/search?api-version={apiVersion}
//
// Documents are ingested out-of-band by the operator's pipeline; this
// policy never writes to the index. Each document is expected to carry the
// chunk text (in the configured `textField`) plus whatever fields the
// ingestion pipeline attached (namespace, tenant, source, …), which the
// retrieval filter matches against via an OData `$filter` expression.
//
// NOTE: `@search.score` is Azure's reranked score (BM25 + vector + optional
// semantic reranker), NOT raw cosine. Tune `similarityThreshold` against
// your corpus rather than copying cosine-based values from other variants.

struct PdkAzureAiSearchStore {
    cfg: GenStore,
    http: Rc<HttpClient>,
}

impl PdkAzureAiSearchStore {
    fn new(cfg: GenStore, http: Rc<HttpClient>) -> Self {
        Self { cfg, http }
    }

    fn timeout(&self) -> Duration {
        Duration::from_millis(self.cfg.timeout_ms.unwrap_or(5000) as u64)
    }

    fn text_field(&self) -> &str {
        self.cfg.text_field.as_deref().unwrap_or(DEFAULT_TEXT_FIELD)
    }

    fn vector_field(&self) -> &str {
        self.cfg
            .vector_field
            .as_deref()
            .unwrap_or(DEFAULT_VECTOR_FIELD)
    }

    fn api_version(&self) -> &str {
        self.cfg
            .api_version
            .as_deref()
            .unwrap_or(DEFAULT_API_VERSION)
    }

    fn auth_headers<'a>(&'a self) -> Vec<(&'a str, &'a str)> {
        vec![
            ("content-type", "application/json"),
            ("api-key", self.cfg.api_key.as_str()),
        ]
    }

    fn full_path(&self, suffix: &str) -> String {
        let base = self.cfg.endpoint.uri().path().trim_end_matches('/');
        let index = &self.cfg.index_name;
        if base.is_empty() {
            format!("/indexes/{index}{suffix}")
        } else {
            format!("{base}/indexes/{index}{suffix}")
        }
    }

    /// Translate the backend-agnostic [`RetrievalFilter`] into an Azure
    /// OData `$filter` string: `field eq 'value' and field2 eq 'value2'`.
    /// Single quotes in values are escaped by doubling.
    fn build_odata_filter(filter: &RetrievalFilter) -> String {
        filter
            .must_match
            .iter()
            .map(|(k, v)| format!("{} eq '{}'", k, v.replace('\'', "''")))
            .collect::<Vec<_>>()
            .join(" and ")
    }
}

#[async_trait(?Send)]
impl VectorStore for PdkAzureAiSearchStore {
    /// `POST /indexes/{index}/docs/search?api-version=…` with a
    /// `vectorQueries` entry (`k = top_k`) and an OData `$filter` derived
    /// from the caller's filter, returning ranked chunks.
    async fn retrieve(
        &self,
        vector: &[f32],
        top_k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Chunk>, StoreError> {
        let vfield = self.vector_field();
        let mut body = serde_json::json!({
            "count": false,
            "vectorQueries": [{
                "kind": "vector",
                "vector": vector,
                "fields": vfield,
                "k": top_k,
            }]
        });
        // Only attach a filter when there are clauses.
        if !filter.is_empty() {
            body["filter"] =
                serde_json::Value::String(Self::build_odata_filter(filter));
        }

        let full = self.full_path(&format!(
            "/docs/search?api-version={}",
            self.api_version()
        ));
        let body_string = body.to_string();
        let resp = self
            .http
            .request(&self.cfg.endpoint)
            .path(&full)
            .headers(self.auth_headers())
            .timeout(self.timeout())
            .body(body_string.as_bytes())
            .post()
            .await
            .map_err(|e| StoreError::Upstream {
                status: 0,
                body: format!("{e:?}"),
            })?;

        let status = resp.status_code() as u16;
        if !(200..300).contains(&status) {
            return Err(StoreError::Upstream {
                status,
                body: String::from_utf8_lossy(resp.body()).to_string(),
            });
        }

        let parsed: serde_json::Value = serde_json::from_slice(resp.body())
            .map_err(|e| StoreError::Malformed(e.to_string()))?;
        let results = parsed
            .get("value")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();

        let text_field = self.text_field();
        let mut out = Vec::with_capacity(results.len());
        for d in results {
            let score = d
                .get("@search.score")
                .and_then(|v| v.as_f64())
                .map(|f| f as f32)
                .unwrap_or(0.0);
            let id = match d.get("id") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
            // A chunk with no retrievable text is useless for injection —
            // skip it rather than inject an empty block.
            let text = d
                .get(text_field)
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            if text.is_empty() {
                continue;
            }
            out.push(Chunk {
                id,
                score,
                text,
                metadata: d,
            });
        }
        Ok(out)
    }
}
