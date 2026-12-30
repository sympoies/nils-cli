## 2026-12-30 - Separate verified runtime exit from a failed launch
<!-- devlog-id: 2026-12-30-verified-stop-and-applied-binding -->

### Result

- Conditional deletion and mailbox transfer still accept a proven failed
  launch. Only a verified exit returns current and prior runtime identities.
  Retained Codex resume can read the applied account and revision together.

### Why / context

- A failed launch can be safe to remove even though it supplies no evidence
  that a writer exited. Reconnect evidence also needs the revision checked
  against the same launch and account.

### Evidence

- Synthetic CLI regressions on the original implementation cover missing,
  conflicting and live runtime boundaries and contradictory reconnect markers.
  Unit tests check the extracted identities and binding pair.

### Links

- Refs #5315
