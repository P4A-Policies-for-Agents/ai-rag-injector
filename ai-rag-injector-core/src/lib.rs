// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! `ai-rag-injector-core` — the backend-agnostic core of the AI RAG
//! Injector policy family.
//!
//! Gateway-side Retrieval-Augmented Generation: on the **request leg** the
//! policy extracts the caller's latest user turn, embeds it, retrieves the
//! most relevant document chunks from a vector store, assembles them into a
//! context block, and injects that block into the outbound LLM request —
//! all before the request reaches the model. The response leg is never
//! touched, so token streaming is unaffected.
//!
//! The crate is split into single-responsibility stages so each is unit
//! testable without PDK or the network:
//! - [`extract`] — pull the retrieval query from the six LLM wire formats.
//! - [`retrieve`] — embed, filter, top-k, and gate the query.
//! - [`assemble`] — token-budgeted context block + citations.
//! - [`inject`] — weave the context into the request JSON per mode/format.
//! - [`driver`] — the PDK request-filter glue that ties them together.
//! - [`embed`] / [`store`] — the [`Embedder`] and [`VectorStore`] contracts
//!   each variant binary implements against its REST surface.

pub mod assemble;
pub mod config;
pub mod driver;
pub mod embed;
pub mod error;
pub mod extract;
pub mod inject;
pub mod retrieve;
pub mod store;
