## 2026-12-01 - agent-session: federated send label preconditions (#4299)
<!-- devlog-id: 2026-12-01-issue-4299-federated-send-label -->

### Result

- message send --to-machine with --expect-label queues an envelope carrying the
  expectation under remote-message.v3; the receiving daemon compares under the
  recipient session lock before admission and refuses a stale label with
  send-label-mismatch, leaving the sender outbox entry terminal rejected

### Why / context

- Local send labels (#4081) fail closed for federated recipients, so a role
  moved between hosts could not be guarded; a stale request must not reach the
  old or new holder later

### Evidence

- Red (before the change): cargo nextest run -p nils-agent-session
  send_label_tests failed 2 of 2 on the first assertion (the daemon route
  rejected a guarded submit, so no stale request could be refused); Green: the
  stale-generation test (A -> B -> A and a fresh generation on B deliver once,
  the stale request reaches neither session), the legacy-receiver test and the
  ingress schema test pass; affected suite (coordination::, the two-root HTTP
  federation fixture, send_label, service_mailbox) 403 passed
- Own-compat: the journal moves to v7 only once a labeled entry exists; a
  future reader must keep v7 and the v3 envelope schema with expect_label
- Not run to completion on this host: workspace local-fast stopped on an
  unrelated claude-cli deadline test and a macOS system Python cache leak
  reported by the admission integration test; CI on the PR head covers it

### Links

- <https://github.com/sympoies/nils-cli/issues/4299>
