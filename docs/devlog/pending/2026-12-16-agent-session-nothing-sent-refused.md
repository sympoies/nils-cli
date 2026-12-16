## 2026-12-16 - agent-session: classify nothing-sent failures as refused and record delivery proof
<!-- devlog-id: 2026-12-16-agent-session-nothing-sent-refused -->

### Result

- Such failures are refused at any stage; a missing or null flag stays unknown.
  Submitted receipts gain an additive delivery_proof (native_ack, bridge_ack,
  hook_turn, queue_sighting, transcript_match); older receipts still load.

### Why / context

- A failure where nothing reached the provider (dispatched, pasted and
  submitted all explicitly false) was reported as unknown at non-admission
  stages, so callers could not tell a safe resend from an unknown outcome.

### Evidence

- TODO
