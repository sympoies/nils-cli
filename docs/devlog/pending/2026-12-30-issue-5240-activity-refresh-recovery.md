## 2026-12-30 - Recover the activity stream after a failed refresh
<!-- devlog-id: 2026-12-30-issue-5240-activity-refresh-recovery -->

### Result

- The broker retries a failed runtime snapshot with capped backoff. A
  successful collection restores new subscriptions and heartbeats. A timestamp
  and safe code identify the first failure in each episode.

### Why / context

- A single failed scan used to end the change loop for the lifetime of the
  daemon. Watcher and startup failures still require a restart because a
  successful scan alone cannot establish notification coverage.

### Evidence

- The paused-time HTTP regression reproduced a second 503 instead of 200 after
  the first retry deadline on the original implementation.

### Links

- <https://github.com/sympoies/nils-cli/issues/5240>
