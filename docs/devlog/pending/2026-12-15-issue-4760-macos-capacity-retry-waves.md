## 2026-12-15 - Merge-group macOS capacity retry waves
<!-- devlog-id: 2026-12-15-issue-4760-macos-capacity-retry-waves -->

### Result

- A merge group now retries unacquired or set-up-failed macOS jobs in up to
  three waves (_retry, _retry2, _retry3), with a 2-minute backoff before waves
  2 and 3; other events keep one wave.
- macos_check stays the required check; a real test or lint failure still fails
  the gate at once.

### Why / context

- Hosted macOS capacity misses were intermittent: every ejected merge group had
  at least one retried job acquired, so one more attempt would likely have
  passed, while each ejection restarts every queued pull request (#4760).

### Evidence

- TODO
