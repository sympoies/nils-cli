## 2026-12-31 - Keep opted-in Codex writes under the admission lock
<!-- devlog-id: 2026-12-31-codex-attention-write-lifetime -->

### Result

- The session list advertises require_unblocked. A timed-out queued reply can
  be refused before the consumer takes the lock. A lost acknowledgment after a
  possible write remains uncertain.

### Why / context

- A readiness check alone cannot protect a queued command after the caller
  stops waiting. The caller and consumer now compete for one record lock, which
  the consumer holds through the socket write.

### Evidence

- A paused-clock test observed one late turn/start before the fix and zero
  after it. The readiness race, checkpoint and session list tests passed.

### Links

- <https://github.com/sympoies/nils-cli/pull/5596>
