# pdk-unit hangs on request-body-rewrite policies

**Symptom:** a `pdk-unit` configure-time test (`UnitTestBuilder … .request(...)`)
hangs forever when the request under test carries a body, but only for this
family of policies — the sibling `ai-semantic-cache` unit tests drive a
full-bodied request fine.

**Cause:** the RAG driver rewrites the request body via
`RequestState::into_headers_body_state()` (gated behind the pdk
`enable_stop_iteration` feature). That path calls
`reactor.set_headers_paused(true)` and then awaits the body event
(`pdk-classy` `HeadersBodyExchange::new`). The `pdk-unit` poll loop does not
drive that headers-pause → resume transition to completion, so the future
never resolves and the test wedges. `ai-semantic-cache` only *reads* the body
(`into_body_state()`), which does not pause headers, so it never hits this.

**Fix (applied in `src/tests.rs`):** the configure-time tests exist only to
assert `configure` accepts/rejects a config — not to exercise the lifecycle.
Send a **bodyless** request. With no body, `HeadersBodyExchange::new` returns
early without pausing; the filter sees an empty (non-JSON) body and forwards
untouched, and the backend 200 flows back — proving `configure` ran and the
URL validation passed. The reject tests bail inside `configure` before
`launch`, so they were never affected.

The full retrieve → assemble → inject lifecycle (which needs a real body) is
covered in `tests/qdrant_local.rs` against a live Qdrant container under
Docker Desktop, where the real gateway drives the pause/resume correctly.

**Do not** try to "fix" this by removing the experimental features or switching
to `into_body_state()` — the policy genuinely needs `set_body` on the request
leg. The limitation is in the unit harness, not the policy.
