## 2026-12-17 - Rate-limited reads retry once as the read fallback principal
<!-- devlog-id: 2026-12-17-identity-read-fallback-forge-cli -->

### Result

- Under an enforced identity policy, an `api_read` that fails with
  `backend_rate_limited` for a principal with a `read_fallback` is retried
  exactly once as the fallback principal, for GraphQL and REST reads. Any other
  outcome returns the original error unchanged.
- Each decision is audited as `read_fallback` (`attempted`,
  `skipped_same_credential`, `skipped_unresolved`, `fallback_limited`).
  `identity usage` does not count these records as calls or refusals.
- Writes never reach the fallback; reads without a `read_fallback` behave as
  before.


### Why / context

- Second of four steps for #4826. A thread-local flag set for the attempt only
  makes `prepare_api` authorize the fallback as `api_read`, and is restored on
  drop.


### Evidence

- `identity_read_fallback` forge-cli integration tests cover the retry and
  audit, a limited fallback, no fallback on a REST read, the unchanged GraphQL
  retry, an uncovered fallback target and a write.
