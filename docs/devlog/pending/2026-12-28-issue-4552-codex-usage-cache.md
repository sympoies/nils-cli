## 2026-12-28 - Keep Codex rate-limit observations out of login files
<!-- devlog-id: 2026-12-28-issue-4552-codex-usage-cache -->

### Result

- Usage polls persist only the prompt-segment cache. Each table row carries the
  reset times of its live response or selected cache entry. Cache write
  failures report a fixed diagnostic and preserve the live result.
- Codex binds each cache entry to the identity of the successful request.
  Token rotation preserves a hit. Replacing a login, losing its identity or
  reading an unbound entry yields a miss, including during stale fallback.

### Why / context

- The login writer lock did not cover auth refresh. Removing the usage writer
  prevents a concurrent refresh from being overwritten. Reading the cache again
  after other workers finish could lose reset times if another poll clears it.
- The profile name can stay the same when its owner changes during a request.
  The digest therefore comes from the request snapshot. Older readers ignore
  unknown fields, so a separate `.kv2` extension keeps them from consuming
  observations whose binding they cannot verify.

### Evidence

- Both synthetic login byte checks failed before the change. All 203 focused
  rate-limit tests passed across the Codex CLI, Claude CLI and shared library,
  including a cache clear between requests and a login rotation during a failed
  cache write.
- Both writable-cache replacement cases exposed the prior account’s quota
  before the binding fix. The 347 focused tests passed serially, including
  same-account token rotation, a changed identity on retry, stale fallback
  and unbound entries.

### Links

- <https://github.com/sympoies/nils-cli/issues/4552>
