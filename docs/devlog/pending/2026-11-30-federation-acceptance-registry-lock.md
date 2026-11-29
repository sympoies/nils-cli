## 2026-11-30 - Serialize federation acceptance registry edits with the broker
<!-- devlog-id: 2026-11-30-federation-acceptance-registry-lock -->

### Result

- Fixture registry edits now take the registry flock and publish atomically; a
  deterministic concurrent-commit test covers the read-modify-write window.

### Why / context

- two_root_http_federation_acceptance intermittently lost a delivered message:
  the fixture rewrote the destination registry without the registry lock and
  with a truncating write, racing the broker commit.

### Evidence

- TODO
