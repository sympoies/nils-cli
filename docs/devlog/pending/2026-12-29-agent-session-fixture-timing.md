## 2026-12-29 - Remove timing races from five agent-session fixtures
<!-- devlog-id: 2026-12-29-agent-session-fixture-timing -->

### Result

- Seed the 256 unread messages in one registry write. Restore blocking reads
  for both console HTTP stubs.
- Check the rollout binding directly, compare audit records at the endpoint
  timestamp and use the frozen activity clock for both Claude observations.

### Why / context

- A stale heartbeat prevented the wait from returning a cursor. A nonblocking
  accept could precede the first request bytes. Scheduling also consumed a
  proof window or moved a reading across a second boundary.

### Evidence

- An aged heartbeat, a delayed request on a nonblocking socket and delays at
  the three clock boundaries reproduced all five failures. An injected fallback
  POST still failed the request count assertion.

### Links

- Refs #5372
- Refs #4981
- Refs #4949
- Refs #4852
- Refs #4771
