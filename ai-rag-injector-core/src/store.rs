// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! Vector-store contract shared by every variant binary.
//!
//! Unlike the sibling `ai-semantic-cache` family — whose store both reads
//! and writes cached responses — the RAG injector is **query-only**. It
//! never ingests or mutates the store; documents are populated out-of-band
//! by the operator's ingestion pipeline. The trait therefore exposes a
//! single [`VectorStore::retrieve`] method returning ranked text chunks.
//!
//! There is exactly one `VectorStore` impl per variant binary, so the
//! `dyn` dispatch cost is one vtable slot per request — negligible
//! relative to the network round-trip it dispatches.

use crate::error::StoreError;
use async_trait::async_trait;
use serde_json::Value;

/// A single retrieved document chunk.
#[derive(Debug, Clone)]
pub struct Chunk {
    /// Backend point id, surfaced for citations / correlation.
    pub id: String,
    /// Similarity score as returned by the backend (cosine in `[-1, 1]`
    /// for the default metric).
    pub score: f32,
    /// The chunk's retrievable text — read from the configured payload /
    /// metadata field.
    pub text: String,
    /// The full payload/metadata blob, so citation rendering can pull
    /// arbitrary fields (source, title, url, …).
    pub metadata: Value,
}

/// Backend-agnostic retrieval filter. Every `(field, value)` pair must
/// match (logical AND). Each variant translates this into its own filter
/// dialect (Qdrant `filter.must`, Pinecone `filter`, Azure `$filter`, …).
///
/// The retriever populates this from the namespace partition, operator
/// `metadataFilters`, and — when identity-aware retrieval is enabled — the
/// authenticated caller's id/principal.
#[derive(Debug, Clone, Default)]
pub struct RetrievalFilter {
    pub must_match: Vec<(String, String)>,
}

impl RetrievalFilter {
    pub fn push(&mut self, field: impl Into<String>, value: impl Into<String>) {
        self.must_match.push((field.into(), value.into()));
    }

    pub fn is_empty(&self) -> bool {
        self.must_match.is_empty()
    }
}

/// Implementations target single-threaded wasm runtimes — see `Embedder`
/// for the same rationale. `?Send` futures, no `Send + Sync` super-bounds.
#[async_trait(?Send)]
pub trait VectorStore {
    /// Return up to `top_k` chunks most similar to `vector`, restricted to
    /// documents matching every clause of `filter`. Ordering is by
    /// descending score. Score thresholding and relevance gating are the
    /// caller's (retriever's) responsibility, not the store's.
    async fn retrieve(
        &self,
        vector: &[f32],
        top_k: usize,
        filter: &RetrievalFilter,
    ) -> Result<Vec<Chunk>, StoreError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_push_and_empty() {
        let mut f = RetrievalFilter::default();
        assert!(f.is_empty());
        f.push("namespace", "docs");
        f.push("tenant", "acme");
        assert_eq!(f.must_match.len(), 2);
        assert_eq!(f.must_match[0], ("namespace".to_string(), "docs".to_string()));
    }
}
