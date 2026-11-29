## 2026-11-29 - Deterministic agent-session composer module tests
<!-- devlog-id: 2026-11-29-composer-module-deterministic -->

### Result

- The synthetic composer module now signals readiness before the sender starts
  and runs until the sender returns, replacing its fixed 10s deadline and 5s
  bridge timeout.

### Why / context

- The agent-session tempdir probe failed intermittently under load when the
  sender and the Node module raced each other (#4252).

### Evidence

- TODO
