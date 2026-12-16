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

- New classify tests: nothing-sent claimed-stage failures are refused, while
  dispatched, null-submitted and missing-flag failures stay unknown (red at
  main, green after). The Claude queued and keyed Codex receipt tests assert
  delivery_proof. `scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` passed.
