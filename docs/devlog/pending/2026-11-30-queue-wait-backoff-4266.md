## 2026-11-30 - Back off merge queue waits and read GraphQL as api_read
<!-- devlog-id: 2026-11-30-queue-wait-backoff-4266 -->

### Result

- `pr merge` waits for a merge queue with 15 s polls that grow by half per
  unchanged poll up to 120 s and reset on any change to the queue entry. A
  `backend_rate_limited` poll is transient and honours `Retry-After` and
  `X-RateLimit-Reset`, reusing the `pr wait-checks` back-off helpers.
- A `gh api graphql` call is authorized and audited as `api_read` when its
  document is a query and `api_write` when it is a mutation, for every call
  site.
- The delivery runbook documents the expected provider calls for a 30-minute queue wait.


### Why / context

- One queue wait made about 30 audited `api_write` provider calls per minute on a
  shared account, because it polled at a fixed interval and every GraphQL read
  counted as a write.


### Evidence

- A fake-provider, fake-clock test counts 121 provider calls for a 30-minute
  wait on the previous code and 20 now (about 6x fewer), with no mutation after
  the enqueue.

