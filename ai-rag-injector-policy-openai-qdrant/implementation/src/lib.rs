// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! ai-rag-injector-policy-openai-qdrant — variant binary.
//!
//! All shared lifecycle plumbing (the request filter, query extraction,
//! retrieval gating, context assembly, injection, header stamping, and the
//! OpenAI-compatible embedder) lives in `ai_rag_injector_core::driver`.
//! This crate ships only:
//! - `PdkQdrantStore`: a query-only PDK-flavored `VectorStore` targeting
//!   the Qdrant REST search API
//!   (`POST /collections/<name>/points/search` with a payload filter).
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

const POLICY_NAME: &str = "ai-rag-injector-policy-openai-qdrant";
const DEFAULT_TEXT_FIELD: &str = "text";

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
    // Qdrant baseUrl should be the cluster root; the helper appends
    // /collections/<name>/... so `/collections/foo` already in baseUrl
    // would produce a doubled segment.
    driver::reject_service_path_with_suffix(
        "vectordb.baseUrl",
        cfg.vectordb.base_url.uri().path(),
        &["/collections", "/points", "/points/search"],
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
        Rc::new(PdkQdrantStore::new(store_cfg.clone(), http))
    })
}

// =====================================================================
// PDK-flavored QdrantStore (query-only, REST search API)
// =====================================================================
//
// Endpoint surface (Qdrant 1.x):
//   POST /collections/{name}/points/search
//
// Documents are ingested out-of-band by the operator's pipeline; this
// policy never writes to the store. Each point's `payload` is expected to
// carry the chunk text (in the configured `textField`) plus whatever
// metadata the ingestion pipeline attached (namespace, tenant, source, …),
// which the retrieval filter matches against.

struct PdkQdrantStore {
    cfg: GenStore,
    http: Rc<HttpClient>,
}

impl PdkQdrantStore {
    fn new(cfg: GenStore, http: Rc<HttpClient>) -> Self {
        Self { cfg, http }
    }

    fn timeout(&self) -> Duration {
        Duration::from_millis(self.cfg.timeout_ms.unwrap_or(5000) as u64)
    }

    fn text_field(&self) -> &str {
        self.cfg.text_field.as_deref().unwrap_or(DEFAULT_TEXT_FIELD)
    }

    fn auth_headers<'a>(&'a self) -> Vec<(&'a str, &'a str)> {
        let mut h = vec![("content-type", "application/json")];
        if let Some(k) = self.cfg.api_key.as_deref() {
            h.push(("api-key", k));
        }
        h
    }

    fn full_path(&self, suffix: &str) -> String {
        let base = self.cfg.base_url.uri().path().trim_end_matches('/');
        let collection = &self.cfg.collection;
        if base.is_empty() {
            format!("/collections/{collection}{suffix}")
        } else {
            format!("{base}/collections/{collection}{suffix}")
        }
    }

    /// Translate the backend-agnostic [`RetrievalFilter`] into Qdrant's
    /// `filter.must` array of exact-match clauses.
    fn build_qdrant_filter(filter: &RetrievalFilter) -> serde_json::Value {
        let must: Vec<serde_json::Value> = filter
            .must_match
            .iter()
            .map(|(k, v)| serde_json::json!({"key": k, "match": {"value": v}}))
            .collect();
        serde_json::json!({ "must": must })
    }
}

#[async_trait(?Send)]
impl VectorStore for PdkQdrantStore {
    /// `POST /collections/{name}/points/search` with the caller's filter
    /// and `limit = top_k`, returning ranked chunks.
    async fn retrieve(
        &self,
        vector: &[f32],
        top_k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Chunk>, StoreError> {
        let mut body = serde_json::json!({
            "vector": vector,
            "limit": top_k,
            "with_payload": true,
        });
        // Only attach a filter when there are clauses — an empty `must`
        // is harmless but noisy.
        if !filter.is_empty() {
            body["filter"] = Self::build_qdrant_filter(filter);
        }

        let full = self.full_path("/points/search");
        let body_string = body.to_string();
        let resp = self
            .http
            .request(&self.cfg.base_url)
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
            .get("result")
            .and_then(|r| r.as_array())
            .cloned()
            .unwrap_or_default();

        let text_field = self.text_field();
        let mut out = Vec::with_capacity(results.len());
        for m in results {
            let score = m
                .get("score")
                .and_then(|v| v.as_f64())
                .map(|f| f as f32)
                .unwrap_or(0.0);
            let id = match m.get("id") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => String::new(),
            };
            let payload = m.get("payload").cloned().unwrap_or(serde_json::Value::Null);
            // A chunk with no retrievable text is useless for injection —
            // skip it rather than inject an empty block.
            let text = payload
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
                metadata: payload,
            });
        }
        Ok(out)
    }
}
