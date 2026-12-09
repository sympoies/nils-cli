## 2026-12-09 - Retry a delivered credential generation after a transient verification failure
<!-- devlog-id: 2026-12-09-issue-4545-delivered-generation-retry -->

### Result

- Same-account Claude recovery verifies a newer delivered generation again on
  the next controller tick when the provider check could not answer (timeout,
  service unavailable, helper or response unusable), for as long as the
  existing 30 s wait (120 s for a revoked token) allows. A provider rejection
  such as auth_expired still blocks after one probe, and an equal or older
  generation is never adopted.

### Why / context

- A single unanswered provider check used to block that generation permanently,
  so a session revoked after rotation stayed quarantined until restarted by
  hand. The original production receipt is not retained, so this covers one
  reproduced suspect, not a confirmed root cause.

### Evidence

- Two new generation_wait tests failed before the change and pass after it; 62
  generation_wait and auth_recovery tests pass, including the auth_expired pin.

### Links

- <https://github.com/sympoies/nils-cli/issues/4545>

### Follow-ups

- Record a retained recovery receipt at the next rotation; a
  deferred_until_idle deadline and a rotation epoch change remain unconfirmed.
