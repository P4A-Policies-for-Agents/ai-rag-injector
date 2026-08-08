// SPDX-License-Identifier: Apache-2.0
// Copyright (c) 2026 Salesforce, Inc.
//
// Lightweight harness around the Pinecone Local emulator
// (`ghcr.io/pinecone-io/pinecone-local:latest`) for integration tests.
//
// `pdk-test` doesn't let third-party crates implement its `Config` trait
// (the module is private), so the container is started via `docker run`
// directly. From inside the pdk-test composite network, the gateway reaches
// the index data plane via `http://host.docker.internal:5081` — Docker
// Desktop (mac/Windows) provides this hostname out of the box; Linux needs
// `--add-host=host.docker.internal:host-gateway` on the gateway container,
// which `pdk-test` does not currently support — so this harness is gated
// to macOS/Docker-Desktop runners.
//
// Pinecone Local is an in-memory, API-key-free emulator of the serverless
// data plane: the control plane listens on 5080 and each created index gets
// a data-plane port starting at 5081. It is linux/amd64 only (runs under
// emulation on arm64 macs).
//
// Unlike the sibling `ai-semantic-cache` harness, the RAG injector is
// QUERY-ONLY: it never writes to Pinecone. The store must be pre-populated
// with document chunks out-of-band, so this harness exposes `seed_doc`
// (an upsert of a document chunk with a `text` metadata field).

use std::process::Command;

const IMAGE: &str = "ghcr.io/pinecone-io/pinecone-local:latest";
pub const CONTROL_PORT: u16 = 5080;
pub const DATA_PORT: u16 = 5081;

/// Reachable from inside the pdk-test docker network (the index data plane).
pub const INDEX_HOST_FOR_FLEX: &str = "http://host.docker.internal:5081";
/// Reachable from the host (cargo-test process).
pub const CONTROL_URL_FOR_HOST: &str = "http://localhost:5080";
pub const DATA_URL_FOR_HOST: &str = "http://localhost:5081";

pub struct PineconeLocal {
    container_id: String,
}

impl PineconeLocal {
    pub fn start() -> anyhow::Result<Self> {
        // Kill any leftover from a prior aborted test run.
        let _ = Command::new("docker")
            .args(["rm", "-f", "ai-rag-injector-pc-local"])
            .output();

        let out = Command::new("docker")
            .args([
                "run",
                "-d",
                "--rm",
                "--name",
                "ai-rag-injector-pc-local",
                "-p",
                &format!("{CONTROL_PORT}:5080"),
                "-p",
                &format!("{DATA_PORT}:5081"),
                "-e",
                "PORT=5080",
                "-e",
                "PINECONE_HOST=localhost",
                IMAGE,
            ])
            .output()?;
        if !out.status.success() {
            anyhow::bail!(
                "docker run pinecone-local failed: {}",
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
/// goes out of scope, including on panic.
impl Drop for PineconeLocal {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Block until the control plane responds to `GET /indexes`.
pub async fn wait_ready() -> anyhow::Result<()> {
    let url = format!("{CONTROL_URL_FOR_HOST}/indexes");
    let client = reqwest::Client::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while std::time::Instant::now() < deadline {
        if let Ok(r) = client.get(&url).send().await {
            if r.status().is_success() {
                return Ok(());
            }
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    }
    anyhow::bail!("Pinecone Local control plane at {url} not ready after 30s")
}

/// Create a serverless index (metric=cosine) on the control plane. Pinecone
/// Local assigns it the first free data-plane port (5081 for the first
/// index). Idempotent-ish: a 409 (already exists) is treated as success.
pub async fn create_index(name: &str, dimension: u32) -> anyhow::Result<()> {
    let url = format!("{CONTROL_URL_FOR_HOST}/indexes");
    let body = serde_json::json!({
        "name": name,
        "dimension": dimension,
        "metric": "cosine",
        "spec": { "serverless": { "cloud": "aws", "region": "us-east-1" } }
    });
    let resp = reqwest::Client::new().post(&url).json(&body).send().await?;
    let status = resp.status();
    if status.is_success() || status.as_u16() == 409 {
        // Give the data plane a moment to come up on its port.
        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        return Ok(());
    }
    let t = resp.text().await.unwrap_or_default();
    anyhow::bail!("create_index {name}: {status} {t}")
}

/// Seed a single document chunk into the index data plane. Stands in for an
/// out-of-band ingestion pipeline — the RAG injector never writes, only
/// reads. `text` lands in the `text` metadata field the policy reads back
/// as chunk content; `source` is the citation label; `extra` merges
/// arbitrary extra metadata keys (e.g. a `tenant` for identity-scoped
/// retrieval).
pub async fn seed_doc(
    id: &str,
    namespace: &str,
    vector: Vec<f32>,
    text: &str,
    source: &str,
    extra: serde_json::Value,
) -> anyhow::Result<()> {
    let url = format!("{DATA_URL_FOR_HOST}/vectors/upsert");
    let mut metadata = serde_json::json!({
        "namespace": namespace,
        "text": text,
        "source": source,
    });
    if let (Some(dst), Some(src)) = (metadata.as_object_mut(), extra.as_object()) {
        for (k, v) in src {
            dst.insert(k.clone(), v.clone());
        }
    }
    let body = serde_json::json!({
        "vectors": [{
            "id": id,
            "values": vector,
            "metadata": metadata,
        }]
    });
    let resp = reqwest::Client::new()
        .post(&url)
        .header("Api-Key", "pclocal")
        .header("X-Pinecone-API-Version", "2025-01")
        .json(&body)
        .send()
        .await?;
    if !resp.status().is_success() {
        let s = resp.status();
        let t = resp.text().await.unwrap_or_default();
        anyhow::bail!("seed_doc: {s} {t}");
    }
    Ok(())
}
