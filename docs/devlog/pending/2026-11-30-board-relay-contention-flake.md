## 2026-11-30 - Make the board relay registry contention test deterministic
<!-- devlog-id: 2026-11-30-board-relay-contention-flake -->

### Result

- The fixture now waits up to a deadline for transient registry lock holders
  before holding the lock, and a new test covers that wait.

### Why / context

- The non-blocking lock attempt raced serve startup and failed in a small share
  of runs, which could block required checks (#4271).

### Evidence

- TODO
