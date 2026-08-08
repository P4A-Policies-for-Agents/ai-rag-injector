// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.

//! PDK driver glue shared by every variant binary.
//!
//! Each variant's `lib.rs` reduces to:
//! 1. Build a [`DriverConfig`] from its generated config.
//! 2. Build an [`Embedder`] factory and a [`VectorStore`] factory that
//!    target the variant's REST surface.
//! 3. Hand both to [`run`] inside the `#[entrypoint]`.
//!
//! Unlike the sibling `ai-semantic-cache` family, the RAG injector is a
//! **request-leg-only** policy: it reads and rewrites the outbound LLM
//! request body and never touches the response. That means there is no
//! `on_response` filter at all — the upstream response (including any
//! token stream) flows back to the client completely untouched.
//!
//! The driver owns:
//! - The `on_request` lifecycle: read body → extract query → read caller
//!   identity → retrieve → assemble → inject → rewrite body.
//! - `content-length` fix-up (mandatory before `set_body`) and the
//!   `X-RAG-*` observability headers on the forwarded request.
//! - Fail-open / fail-closed handling of embedder / vector-store errors.

use crate::assemble::{assemble, AssembleConfig, DEFAULT_TEMPLATE};
use crate::config::{FailureMode, InjectionMode, Threshold};
use crate::embed::Embedder;
use crate::error::RagError;
use crate::extract::{ExtractOutcome, PromptExtractor};
use crate::inject::inject;
use crate::retrieve::{CallerIdentity, RetrieveConfig, Retriever};
use crate::store::VectorStore;
use anyhow::Result;
use pdk::authentication::{Authentication, AuthenticationHandler};
use pdk::hl::*;
use pdk::logger;
use pdk::policy_violation::PolicyViolations;
use std::rc::Rc;

/// Observability headers stamped on the forwarded request so the upstream
/// (and gateway logs) can see what the policy did.
pub const X_RAG: &str = "x-rag-injected";
pub const X_RAG_NAMESPACE: &str = "x-rag-namespace";
pub const X_RAG_CHUNKS: &str = "x-rag-chunks";

/// Reject Service URIs whose path already includes a sub-path the helper
/// is going to append (causing `/v1/embeddings/embeddings` style 404s).
///
/// PDK's `HttpClient.request(...).path(s)` REPLACES the Service URI's
/// path component; helpers in this family read the Service URI path and
/// APPEND the per-endpoint suffix to it. If an operator puts the *full*
/// URL in the Service (`baseUrl: http://x/v1/embeddings`), the helper
/// appends its suffix on top and the request goes to the wrong path.
/// Catch that at startup with a clear error.
pub fn reject_service_path_with_suffix(
    field_name: &str,
    service_path: &str,
    forbidden_suffixes: &[&str],
) -> anyhow::Result<()> {
    let trimmed = service_path.trim_end_matches('/');
    for suffix in forbidden_suffixes {
        if trimmed.ends_with(suffix) {
            anyhow::bail!(
                "{field_name} must NOT include `{suffix}` — the policy appends it. \
                 Got path `{service_path}`. Set the URL to the resource root \
                 (e.g. `https://api.openai.com/v1`) and let the policy append the \
                 endpoint sub-path."
            );
        }
    }
    Ok(())
}

/// Configuration the driver needs from each variant's generated config.
///
/// Variants build this once at policy-init time. Field names use
/// driver-internal conventions; the variant's gcl.yaml field naming is
/// the variant's responsibility.
#[derive(Clone, Debug)]
pub struct DriverConfig {
    pub policy_name: &'static str,
    pub namespace: String,
    pub top_k: usize,
    pub similarity_threshold: f32,
    pub min_relevance: f32,
    pub metadata_filters: Vec<(String, String)>,
    pub identity_filter_field: Option<String>,
    pub max_context_tokens: usize,
    pub context_template: Option<String>,
    pub citations: bool,
    pub citation_field: String,
    pub injection_mode: String,
    pub prompt_extractor: String,
    pub failure_mode: String,
}

impl DriverConfig {
    fn retrieve_config(&self) -> Result<RetrieveConfig> {
        let threshold =
            Threshold::new(self.similarity_threshold).map_err(|e| anyhow::anyhow!(e))?;
        Ok(RetrieveConfig {
            namespace: self.namespace.clone(),
            top_k: self.top_k,
            similarity_threshold: threshold,
            min_relevance: self.min_relevance,
            metadata_filters: self.metadata_filters.clone(),
            identity_filter_field: self
                .identity_filter_field
                .clone()
                .filter(|s| !s.is_empty()),
        })
    }

    fn assemble_config(&self) -> AssembleConfig {
        AssembleConfig {
            max_context_tokens: self.max_context_tokens,
            template: self
                .context_template
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| DEFAULT_TEMPLATE.to_string()),
            citations: self.citations,
            citation_field: self.citation_field.clone(),
        }
    }

    fn injection_mode(&self) -> Result<InjectionMode> {
        InjectionMode::parse(&self.injection_mode).map_err(|e| anyhow::anyhow!(e))
    }

    fn extractor(&self) -> Result<PromptExtractor> {
        PromptExtractor::parse(&self.prompt_extractor).map_err(|e| anyhow::anyhow!(e))
    }

    fn failure_mode(&self) -> Result<FailureMode> {
        Ok(match self.failure_mode.as_str() {
            "fail_open" => FailureMode::FailOpen,
            "fail_closed" => FailureMode::FailClosed,
            other => anyhow::bail!("unknown failure_mode: {other}"),
        })
    }
}

/// Factory closure producing an [`Embedder`] given a per-request PDK
/// `HttpClient` (which is `!Send + !Sync` and request-scoped).
pub type EmbedderFactory = Rc<dyn Fn(Rc<HttpClient>) -> Rc<dyn Embedder>>;

/// Factory closure producing a [`VectorStore`].
pub type StoreFactory = Rc<dyn Fn(Rc<HttpClient>) -> Rc<dyn VectorStore>>;

/// Immutable per-policy settings resolved once at init, shared into every
/// request via `Rc`.
struct Resolved {
    cfg: DriverConfig,
    retrieve_cfg: RetrieveConfig,
    assemble_cfg: AssembleConfig,
    injection_mode: InjectionMode,
    extractor: PromptExtractor,
    failure_mode: FailureMode,
}

/// Wires the variant's [`Embedder`] and [`VectorStore`] factories to the
/// PDK request filter and starts the policy. Call from the variant's
/// `#[entrypoint]`.
pub async fn run(
    launcher: Launcher,
    cfg: DriverConfig,
    policy_violations: PolicyViolations,
    embedder: EmbedderFactory,
    store: StoreFactory,
) -> Result<()> {
    let resolved = Rc::new(Resolved {
        retrieve_cfg: cfg.retrieve_config()?,
        assemble_cfg: cfg.assemble_config(),
        injection_mode: cfg.injection_mode()?,
        extractor: cfg.extractor()?,
        failure_mode: cfg.failure_mode()?,
        cfg,
    });
    let pv = Rc::new(policy_violations);

    let filter = on_request(move |req: RequestState, http_client: HttpClient, auth: Authentication| {
        let resolved = resolved.clone();
        let pv = pv.clone();
        let embedder = embedder.clone();
        let store = store.clone();
        async move {
            request_filter(req, http_client, auth, resolved, pv, embedder, store).await
        }
    });
    launcher.launch(filter).await?;
    Ok(())
}

/// Read the authenticated caller from the PDK `Authentication` injectable.
/// All fields are `None` when no upstream auth policy ran.
fn caller_identity(auth: &Authentication) -> CallerIdentity {
    match auth.authentication() {
        Some(data) => CallerIdentity {
            client_id: data.client_id,
            principal: data.principal,
        },
        None => CallerIdentity::default(),
    }
}

async fn request_filter(
    req: RequestState,
    http_client: HttpClient,
    auth: Authentication,
    resolved: Rc<Resolved>,
    pv: Rc<PolicyViolations>,
    embedder_factory: EmbedderFactory,
    store_factory: StoreFactory,
) -> Flow<()> {
    let policy = resolved.cfg.policy_name;

    // Both headers and body — we must strip `content-length` before
    // rewriting the body, and read the body to extract the query.
    let state = req.into_headers_body_state().await;
    let body = state.handler().body();

    // Parse the request as JSON. A non-JSON / unparseable body is not an
    // LLM chat request we understand — forward it untouched.
    let mut json = match serde_json::from_slice::<serde_json::Value>(&body) {
        Ok(v) => v,
        Err(_) => {
            log_skip(policy, "non-json body");
            return Flow::Continue(());
        }
    };

    // Extract the retrieval query (latest user turn) for the configured
    // provider shape.
    let extracted = match resolved.extractor.extract(&json) {
        ExtractOutcome::Ok(e) => e,
        ExtractOutcome::Skip(reason) => {
            log_skip(policy, reason);
            return Flow::Continue(());
        }
    };

    let identity = caller_identity(&auth);

    // Retrieve → gate.
    let http = Rc::new(http_client);
    let retriever = Retriever {
        config: resolved.retrieve_cfg.clone(),
        embedder: embedder_factory(http.clone()),
        store: store_factory(http),
    };
    let chunks = match retriever.retrieve(&extracted.query, &identity).await {
        Ok(c) => c,
        Err(e) => return handle_failure(policy, resolved.failure_mode, &pv, e),
    };

    if chunks.is_empty() {
        // Nothing cleared the gate (or identity-scoped search was skipped).
        // Forward untouched, but mark that the policy ran.
        stamp_headers(state.handler(), &resolved.cfg.namespace, false, 0);
        log_result(policy, &resolved.cfg.namespace, 0, false);
        return Flow::Continue(());
    }

    // Assemble the context block and inject it into the parsed body.
    let assembled = assemble(&chunks, &resolved.assemble_cfg);
    let injected = inject(
        &mut json,
        &assembled.text,
        resolved.injection_mode,
        resolved.extractor,
    );

    if !injected {
        stamp_headers(state.handler(), &resolved.cfg.namespace, false, 0);
        log_result(policy, &resolved.cfg.namespace, 0, false);
        return Flow::Continue(());
    }

    // Serialize the mutated body and write it back. `content-length` MUST
    // be removed first, otherwise the gateway forwards a stale length and
    // the upstream truncates or rejects the larger body.
    let new_body = match serde_json::to_vec(&json) {
        Ok(b) => b,
        Err(e) => {
            // Re-serialization failure is an internal error, not an
            // upstream one — honor the operator's failure mode.
            return handle_failure(policy, resolved.failure_mode, &pv, RagError::Inject(e.to_string()));
        }
    };
    state.handler().remove_header("content-length");
    if let Err(e) = state.handler().set_body(&new_body) {
        return handle_failure(
            policy,
            resolved.failure_mode,
            &pv,
            RagError::Inject(format!("set_body failed: {e:?}")),
        );
    }

    stamp_headers(state.handler(), &resolved.cfg.namespace, true, assembled.used_chunks);
    log_result(policy, &resolved.cfg.namespace, assembled.used_chunks, true);
    Flow::Continue(())
}

/// Fail-open forwards the request untouched; fail-closed rejects with 503
/// and raises a policy violation.
fn handle_failure(
    policy: &'static str,
    mode: FailureMode,
    pv: &PolicyViolations,
    err: RagError,
) -> Flow<()> {
    match mode {
        FailureMode::FailOpen => {
            logger::warn!("[{policy}] retrieval failed, forwarding untouched (fail_open): {err}");
            Flow::Continue(())
        }
        FailureMode::FailClosed => {
            logger::warn!("[{policy}] retrieval failed (fail_closed): {err}");
            pv.generate_policy_violation();
            Flow::Break(
                Response::new(503).with_body(b"RAG retrieval infrastructure unavailable".to_vec()),
            )
        }
    }
}

fn stamp_headers(handler: &dyn HeadersHandler, namespace: &str, injected: bool, chunks: usize) {
    handler.set_header(X_RAG, if injected { "true" } else { "false" });
    handler.set_header(X_RAG_NAMESPACE, namespace);
    handler.set_header(X_RAG_CHUNKS, &chunks.to_string());
}

fn log_skip(policy: &'static str, reason: &str) {
    logger::info!(
        "{}",
        serde_json::json!({"policy": policy, "event": "skip", "reason": reason})
    );
}

fn log_result(policy: &'static str, namespace: &str, chunks: usize, injected: bool) {
    logger::info!(
        "{}",
        serde_json::json!({
            "policy": policy,
            "event": if injected { "inject" } else { "no-context" },
            "namespace": namespace,
            "chunks": chunks,
        })
    );
}
