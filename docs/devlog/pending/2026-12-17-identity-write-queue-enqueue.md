## 2026-12-17 - Rate-limited writes are queued as durable jobs
<!-- devlog-id: 2026-12-17-identity-write-queue-enqueue -->

### Result

- Under an enforced identity policy, a write that fails with
  `backend_rate_limited` is no longer retried in place. It becomes a durable,
  idempotent job in the private write queue, and the caller gets a
  `write_queued` error (exit 69) carrying `job_id` and `not_before`.
- The job keeps the principal, target and original arguments, and a copy of the
  files the call would have sent. It holds no token.
- Queueing is audited as `write_queued`. A write that cannot be replayed
  faithfully returns the original error with `details.queue = "unsupported"`.
- `pr merge` and `pr ready` lose their in-place retry under a policy. Replay of
  queued jobs follows in the next step.

### Why / context

- Third of four steps for #4826. A write that is retried or lost on a rate limit
  is replaced by a job that is sent once, as the same principal, after the
  provider's reset time.

### Evidence

- Unit tests cover the store (private modes, refused symlinks, idempotent
  publish), payload snapshots and refusals. Integration tests cover the queued
  error, the job content and audit, the same write naming one job, and a write
  never using the read fallback.
