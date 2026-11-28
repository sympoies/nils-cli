## 2026-11-29 - forge-cli wait-checks backs off on rate limits
<!-- devlog-id: 2026-11-29-forge-cli-wait-checks-backs-off-on-rate-limits-18ec4911e90cba30-362f18 -->

### Result

- pr wait-checks treats backend_rate_limited reads as transient, honouring
  Retry-After and X-RateLimit-Reset or doubling the interval up to five
  minutes, within the timeout budget.

### Why / context

- Shared-account polling hit provider rate limits and failed the wait or
  re-read at the fixed interval.

### Evidence

- cargo test -p nils-forge-cli --lib pr_wait_checks; local-fast

### Links

- sympoies/nils-cli#4213
