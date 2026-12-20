## 2026-12-20 - Prevent duplicate writes after ambiguous replay errors
<!-- devlog-id: 2026-12-20-forge-replay-terminal-errors -->

### Result

- Queue replay fails on ambiguous backend errors and rejects absent or finished
  job IDs for explicit runs.

### Why / context

- Backend I/O or authentication errors can be reported after a write starts.

### Evidence

- forge-cli replay classification unit test and explicit job ID integration
  test.
