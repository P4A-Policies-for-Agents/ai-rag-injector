// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! Retrieval stage: query text → embedding → filtered top-k → gated chunks.
//!
//! This is the pure, backend-agnostic core of the request leg. It owns:
//! - building the [`RetrievalFilter`] from the namespace partition,
//!   operator metadata filters, and (optionally) the authenticated
//!   caller's identity — the "identity-aware retrieval" differentiator;
//! - calling the [`Embedder`] then the [`VectorStore`];
//! - applying the two guardrails, `similarityThreshold` (per-chunk floor)
//!   and `minRelevance` (drop the whole result set unless the *best*
//!   chunk clears this bar — prevents injecting weak/irrelevant context).

use crate::config::Threshold;
use crate::embed::Embedder;
use crate::error::RagError;
use crate::store::{Chunk, RetrievalFilter, VectorStore};
use std::rc::Rc;

/// Identity of the authenticated caller, as read from the PDK
/// `Authentication` injectable. All fields optional — populated only when
/// an upstream auth policy ran.
#[derive(Debug, Clone, Default)]
pub struct CallerIdentity {
    pub client_id: Option<String>,
    pub principal: Option<String>,
}

#[derive(Debug, Clone)]
pub struct RetrieveConfig {
    /// Logical partition. Sent as a `namespace` filter clause so different
    /// namespaces never share retrieved documents.
    pub namespace: String,
    pub top_k: usize,
    /// Per-chunk minimum score; chunks below are dropped.
    pub similarity_threshold: Threshold,
    /// Whole-set gate: if the best chunk scores below this, retrieve
    /// nothing (inject nothing). `0.0` disables the gate.
    pub min_relevance: f32,
    /// Static operator-supplied `(field, value)` filter clauses.
    pub metadata_filters: Vec<(String, String)>,
    /// When set, the caller's identity is added as a filter clause using
    /// this payload field name (e.g. `tenant`, `owner`). Empty = disabled.
    pub identity_filter_field: Option<String>,
}

pub struct Retriever {
    pub config: RetrieveConfig,
    pub embedder: Rc<dyn Embedder>,
    pub store: Rc<dyn VectorStore>,
}

impl Retriever {
    /// Build the filter for this request from the namespace, static
    /// operator filters, and — if identity-aware retrieval is enabled —
    /// the caller identity. Returns `None` (skip retrieval entirely) when
    /// identity filtering is enabled but no identity is present, so that a
    /// missing auth context can never widen a tenant-scoped search to the
    /// whole corpus (fail-safe on the security-relevant clause).
    pub fn build_filter(&self, identity: &CallerIdentity) -> Option<RetrievalFilter> {
        let mut filter = RetrievalFilter::default();
        filter.push("namespace", self.config.namespace.clone());
        for (k, v) in &self.config.metadata_filters {
            filter.push(k.clone(), v.clone());
        }
        if let Some(field) = self.config.identity_filter_field.as_deref() {
            let id = identity
                .client_id
                .as_deref()
                .or(identity.principal.as_deref());
            match id {
                Some(v) if !v.is_empty() => filter.push(field, v.to_string()),
                _ => return None, // fail-safe: no identity → no unscoped search
            }
        }
        Some(filter)
    }

    /// Run the full retrieval pipeline for `query`. Returns the gated,
    /// thresholded chunk list (possibly empty → inject nothing).
    pub async fn retrieve(
        &self,
        query: &str,
        identity: &CallerIdentity,
    ) -> Result<Vec<Chunk>, RagError> {
        let filter = match self.build_filter(identity) {
            Some(f) => f,
            None => return Ok(Vec::new()),
        };

        let embedding = self.embedder.embed(query).await?;

        let raw = self
            .store
            .retrieve(&embedding, self.config.top_k, &filter)
            .await?;

        Ok(self.gate(raw))
    }

    /// Apply `similarityThreshold` (per-chunk) then `minRelevance`
    /// (whole-set). Pure — unit-tested without any network.
    pub fn gate(&self, chunks: Vec<Chunk>) -> Vec<Chunk> {
        let floor = self.config.similarity_threshold.value();
        let kept: Vec<Chunk> = chunks
            .into_iter()
            .filter(|c| c.score >= floor)
            .collect();

        // Whole-set relevance gate: the best surviving chunk must clear
        // min_relevance, otherwise inject nothing at all.
        let best = kept.iter().map(|c| c.score).fold(f32::MIN, f32::max);
        if kept.is_empty() || best < self.config.min_relevance {
            return Vec::new();
        }
        kept
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::{EmbedError, StoreError};
    use async_trait::async_trait;
    use serde_json::json;

    struct FakeEmbedder {
        v: Vec<f32>,
        fail: bool,
    }
    #[async_trait(?Send)]
    impl Embedder for FakeEmbedder {
        async fn embed(&self, _t: &str) -> Result<Vec<f32>, EmbedError> {
            if self.fail {
                Err(EmbedError::Timeout)
            } else {
                Ok(self.v.clone())
            }
        }
        fn dimension(&self) -> usize {
            self.v.len()
        }
    }

    struct FakeStore {
        chunks: Vec<Chunk>,
    }
    #[async_trait(?Send)]
    impl VectorStore for FakeStore {
        async fn retrieve(
            &self,
            _v: &[f32],
            _k: usize,
            _f: &RetrievalFilter,
        ) -> Result<Vec<Chunk>, StoreError> {
            Ok(self.chunks.clone())
        }
    }

    fn chunk(id: &str, score: f32) -> Chunk {
        Chunk {
            id: id.into(),
            score,
            text: format!("text-{id}"),
            metadata: json!({}),
        }
    }

    fn retriever(
        chunks: Vec<Chunk>,
        threshold: f32,
        min_relevance: f32,
        identity_field: Option<&str>,
    ) -> Retriever {
        Retriever {
            config: RetrieveConfig {
                namespace: "ns".into(),
                top_k: 5,
                similarity_threshold: Threshold::new(threshold).unwrap(),
                min_relevance,
                metadata_filters: vec![],
                identity_filter_field: identity_field.map(String::from),
            },
            embedder: Rc::new(FakeEmbedder { v: vec![0.1; 3], fail: false }),
            store: Rc::new(FakeStore { chunks }),
        }
    }

    #[test]
    fn gate_drops_below_threshold() {
        let r = retriever(vec![], 0.75, 0.0, None);
        let kept = r.gate(vec![chunk("a", 0.9), chunk("b", 0.5), chunk("c", 0.8)]);
        let ids: Vec<&str> = kept.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["a", "c"]);
    }

    #[test]
    fn gate_min_relevance_drops_whole_set() {
        let r = retriever(vec![], 0.0, 0.85, None);
        // best is 0.8 < 0.85 → nothing injected
        let kept = r.gate(vec![chunk("a", 0.8), chunk("b", 0.7)]);
        assert!(kept.is_empty());
    }

    #[test]
    fn gate_min_relevance_keeps_when_best_clears() {
        let r = retriever(vec![], 0.0, 0.85, None);
        let kept = r.gate(vec![chunk("a", 0.9), chunk("b", 0.7)]);
        assert_eq!(kept.len(), 2);
    }

    #[test]
    fn build_filter_includes_namespace_and_metadata() {
        let mut r = retriever(vec![], 0.5, 0.0, None);
        r.config.metadata_filters = vec![("lang".into(), "en".into())];
        let f = r.build_filter(&CallerIdentity::default()).unwrap();
        assert!(f.must_match.contains(&("namespace".into(), "ns".into())));
        assert!(f.must_match.contains(&("lang".into(), "en".into())));
    }

    #[test]
    fn identity_filter_uses_client_id() {
        let r = retriever(vec![], 0.5, 0.0, Some("tenant"));
        let id = CallerIdentity {
            client_id: Some("acme".into()),
            principal: None,
        };
        let f = r.build_filter(&id).unwrap();
        assert!(f.must_match.contains(&("tenant".into(), "acme".into())));
    }

    #[test]
    fn identity_filter_absent_identity_skips_retrieval() {
        let r = retriever(vec![], 0.5, 0.0, Some("tenant"));
        // No identity + identity filtering enabled → None (skip, fail-safe)
        assert!(r.build_filter(&CallerIdentity::default()).is_none());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retrieve_returns_gated_chunks() {
        let r = retriever(vec![chunk("a", 0.9), chunk("b", 0.4)], 0.75, 0.0, None);
        let out = r.retrieve("q", &CallerIdentity::default()).await.unwrap();
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].id, "a");
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retrieve_absent_identity_returns_empty() {
        let r = retriever(vec![chunk("a", 0.9)], 0.5, 0.0, Some("tenant"));
        let out = r.retrieve("q", &CallerIdentity::default()).await.unwrap();
        assert!(out.is_empty());
    }

    #[tokio::test(flavor = "current_thread")]
    async fn retrieve_propagates_embed_error() {
        let mut r = retriever(vec![chunk("a", 0.9)], 0.5, 0.0, None);
        r.embedder = Rc::new(FakeEmbedder { v: vec![0.1; 3], fail: true });
        assert!(r.retrieve("q", &CallerIdentity::default()).await.is_err());
    }
}
