# `make test` / `make build` needs the definition published to a real Exchange org

**Symptom:** `make test` (and `make build`) fail at the
`cargo anypoint build-policy` step with a bare:

```
Error: No such file or directory (os error 2)
Stack backtrace:
   …
   2: cargo_anypoint::exchange::from_json_path
   3: cargo_anypoint::cli::get_policy_definition_gav
   4: cargo_anypoint::cli::run
```

The `cargo build --target wasm32-wasip1 --release` step *before* it succeeds —
only the policy-packaging step fails.

**Cause — environmental, not a policy defect.** `build-policy` internally calls
`get_policy_definition_gav → from_json_path`, which reads a policy-definition
descriptor that only exists locally **after** the split-model definition has
been published to / fetched from Anypoint Exchange (the GAV-fetch build flow:
`anypoint-cli-v4 pdk fetch-policy --gav=$(cargo anypoint get-policy-definition-gav)`).
This repo's `groupId` is the all-zeros placeholder
(`00000000-0000-0000-0000-000000000000`) and no real Exchange org is wired for
`cargo-anypoint`, so:

- `cargo anypoint get-policy-definition-gav` prints the placeholder GAV, but
- `anypoint-cli-v4 pdk fetch-policy --gav=<placeholder>` returns
  "There was a problem looking for the specified asset", and
- `build-policy` therefore can't find the fetched descriptor and dies with the
  generic `os error 2`.

**Proof it's environmental:** the *shipped, known-good* `ai-semantic-cache`
variants in this same repo fail with the **identical** `from_json_path`
backtrace under the same local toolchain (`cargo-anypoint 1.9.2`,
`anypoint-cli-v4 1.6.25`, no Anypoint auth). It is not specific to
`ai-rag-injector`.

**What this blocks:** only the *execution* of the `pdk-test` integration tests
(`tests/qdrant_local.rs`, `tests/pinecone_local.rs`, `tests/azure_ai_search.rs`)
— because `make test` stages the packaged policy into `policies_config/` (via
`build-policy` → `install-policy`) for the flex-gateway container to mount.

**What still validates locally (all green):**

- `cargo build --workspace --target wasm32-wasip1 --release` — all three
  variant `.wasm` artifacts build.
- `cargo test --workspace --lib` — 52 core tests + 4 configure-time tests per
  variant (bodyless pattern; see `pdk-unit-body-rewrite-hang.md`).
- `cargo test -p <crate> --tests --no-run` with `POLICY_REF_NAME` set — the
  integration-test binaries **compile** cleanly, proving they're structurally
  sound; they just can't be *run* without the packaged policy.

**How to actually run the integration tests:** authenticate `cargo-anypoint` /
`anypoint-cli-v4` against a real Anypoint org, set the real `group_id` in each
`implementation/Cargo.toml` `[package.metadata.anypoint]` (and matching
`definition/exchange.json` `groupId`), publish the definition, then
`make test`. In this project publishing/releasing goes through the **P4A MCP
server** (`submit_policy` / `deploy_policy`) — a human-gated step — so do not
publish just to green the local integration run.

**config.rs is pipeline-faithful.** The checked-in `src/generated/config.rs`
for each variant is the *exact* output of
`cargo anypoint config-gen --manifest ../definition/gcl.yaml` (the nested
metadata-filter item struct is named `MetadataFilters0Config`, as config-gen
emits it — `lib.rs` never names the struct, only its `.field`/`.value`). So the
P4A build pipeline, which regenerates `config.rs` from `gcl.yaml` on deploy,
produces byte-identical code — no local-vs-pipeline drift.
