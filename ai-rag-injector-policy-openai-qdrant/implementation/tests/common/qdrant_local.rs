// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.
//
// Lightweight harness around the Qdrant OSS Docker image
// (`qdrant/qdrant:latest`) for integration tests.
//
// `pdk-test` doesn't let third-party crates implement its `Config` trait
// (the module is private), so the container is started via `docker run`
// directly. From inside the pdk-test composite network, the gateway reaches it
// via `http://host.docker.internal:6333` — Docker Desktop (mac/Windows)
// provides this hostname out of the box; Linux needs
// `--add-host=host.docker.internal:host-gateway` on the gateway container,
// which `pdk-test` does not currently support — so this harness is gated
// to macOS/Docker-Desktop runners.
//
// Unlike the sibling `ai-semantic-cache` harness, the RAG injector is
// QUERY-ONLY: it never writes to Qdrant. The store must be pre-populated
// with document chunks out-of-band, so this harness exposes `seed_doc`
// (an upsert of a document chunk with a `text` payload) and a
// `create_keyword_index` helper — the policy filters retrieval by the
// `namespace` payload field, and Qdrant rejects filters on unindexed
// keyword fields.

use std::process::Command;

const IMAGE: &str = "qdrant/qdrant:latest";
pub const HOST_PORT: u16 = 6333;

/// Reachable from inside the pdk-test docker network.
pub const BASE_URL_FOR_FLEX: &str = "http://host.docker.internal:6333";
/// Reachable from the host (cargo-test process).
pub const BASE_URL_FOR_HOST: &str = "http://localhost:6333";

pub struct QdrantLocal {
    container_id: String,
}

impl QdrantLocal {
    pub fn start() -> anyhow::Result<Self> {
        // Kill any leftover from a prior aborted test run.
        let _ = Command::new("docker")
            .args(["rm", "-f", "ai-rag-injector-qd-local"])
            .output();

        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                "ai-rag-injector-qd-local",
                "-p",
                &format!("{HOST_PORT}:6333"),
                IMAGE,
            ])
            .output()?;
        if !out.status.success() {
            anyhow::bail!(
                "docker run qdrant failed: {}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        let id = String::from_utf8_lossy(&out.stdout).trim().to_string();
        Ok(Self { container_id: id })
    }

    pub fn stop(&self) {
        let _ = Command::new("docker")
            .args(["rm", "-f", &self.container_id])
            .output();
    }
}

/// Reclaim the host-side container automatically when the test fixture
/// goes out of scope, including on panic. Without this, a panicking
/// test leaves the container running until the next `start()` clobbers
/// it.
impl Drop for QdrantLocal {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Block until Qdrant responds to `GET /` (returns the title/version).
pub async fn wait_ready() -> anyhow::Result<()> {
    let url = format!("{BASE_URL_FOR_HOST}/");
    let client = reqwest::Client::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while std::time::Instant::now() < deadline {
        if let Ok(r) = client.get(&url).send().await {
            if r.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    }
    anyhow::bail!("Qdrant at {url} not ready after 20s")
}

pub async fn create_collection(name: &str, dimension: u32) -> anyhow::Result<()> {
    let url = format!("{BASE_URL_FOR_HOST}/collections/{name}");
    let body = serde_json::json!({
        "vectors": {"size": dimension, "distance": "Cosine"}
    });
    let resp = reqwest::Client::new().put(&url).json(&body).send().await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let t = resp.text().await.unwrap_or_default();
        anyhow::bail!("create_collection {name}: {s} {t}");
    }
    Ok(())
}

/// Create a `keyword` payload index. The policy filters every retrieval by
/// the `namespace` payload field (plus any configured metadata / identity
/// field); Qdrant rejects filters on unindexed keyword fields, so the
/// index must exist before traffic flows.
pub async fn create_keyword_index(collection: &str, field: &str) -> anyhow::Result<()> {
    let url = format!("{BASE_URL_FOR_HOST}/collections/{collection}/index?wait=true");
    let body = serde_json::json!({ "field_name": field, "field_schema": "keyword" });
    let resp = reqwest::Client::new().put(&url).json(&body).send().await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let t = resp.text().await.unwrap_or_default();
        anyhow::bail!("create_keyword_index {collection}.{field}: {s} {t}");
    }
    Ok(())
}

/// Seed a single document chunk. Stands in for an out-of-band ingestion
/// pipeline — the RAG injector never writes, only reads. `text` lands in
/// the `text` payload field the policy reads back as chunk content;
/// `source` is the citation label; `extra` merges arbitrary extra payload
/// keys (e.g. a `tenant` for identity-scoped retrieval).
pub async fn seed_doc(
    collection: &str,
    point_id: u64,
    namespace: &str,
    vector: Vec<f32>,
    text: &str,
    source: &str,
    extra: serde_json::Value,
) -> anyhow::Result<()> {
    let url = format!("{BASE_URL_FOR_HOST}/collections/{collection}/points?wait=true");
    let mut payload = serde_json::json!({
        "namespace": namespace,
        "text": text,
        "source": source,
    });
    if let (Some(dst), Some(src)) = (payload.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let body = serde_json::json!({
        "points": [{
            "id": point_id,
            "vector": vector,
            "payload": payload,
        }]
    });
    let resp = reqwest::Client::new().put(&url).json(&body).send().await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let t = resp.text().await.unwrap_or_default();
        anyhow::bail!("seed_doc: {s} {t}");
    }
    Ok(())
}
