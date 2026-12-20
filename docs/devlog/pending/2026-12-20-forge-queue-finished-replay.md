## 2026-12-20 - Report finished queue jobs on explicit replay
<!-- devlog-id: 2026-12-20-forge-queue-finished-replay -->

### Result

- Explicit replay returns the recorded outcome and error kind for a finished
  job without sending another request.

### Why / context

- A completed job remains visible through queue show. Only absent IDs should be
  reported as unknown.

### Evidence

- Queue integration tests cover successful, failed and absent job IDs.
