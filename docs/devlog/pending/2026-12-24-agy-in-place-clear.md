## 2026-12-24 - clear starts a new agy conversation in place
<!-- devlog-id: 2026-12-24-agy-in-place-clear -->

### Result

- agent-session clear on an agy managed session now sends a second ACP
  session/new over the live bridge connection and rebinds the session record,
  activity binding and history source to the fresh conversation, with the
  initial prompt submitted through the bridge
- Refusals map to stable codes: conversation-session-not-idle,
  conversation-state-changed, agy-clear-unsupported, agy-clear-unavailable,
  agy-clear-unconfirmed and the login-expired codes

### Why / context

- Issue #4934: clearing an agy conversation previously required stop and
  resume. The upstream protocol supports a second session/new on a live
  connection (verified by a direct stdio probe against agy 1.6.3), so the owner
  decision recorded on #4924 allows the in-place path

### Evidence

- Fake-provider fixtures in conversation::agy_clear_tests cover the rebind,
  busy refusal, capability refusal and initial-prompt dispatch; usage capture
  re-arms on the new conversation; review regressions cover a slow
  session/new under a short --wait-idle and a refused attempt's whole set of
  late frames (its answer, its option answers and updates for the
  conversation it created) dropped before a later prompt and a retried clear
- continuation_tests cover the login recovery: a clear refuses while the worker
  it reloaded has not ended, a failed reload closes input, and a refused
  clear's late answer closes input neither in the renewal wait nor in the reload

### Links

- Issue #4934

### Follow-ups

- Managed-session live probe on agy 1.6.3 is scheduled separately by the
  maintainer and must pass before merge
