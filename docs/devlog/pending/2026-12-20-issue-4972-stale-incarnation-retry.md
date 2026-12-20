## 2026-12-20 - agent-session outbox repairs stale recipient incarnations with one bounded retry
<!-- devlog-id: 2026-12-20-issue-4972-stale-incarnation-retry -->

### Result

- A cross-host send that meets a replaced recipient incarnation no longer drops
  the message: a first-attempt session-incarnation-conflict on an ordinary session send
  now re-resolves the recipient through discovery, persists the fresher
  incarnation on the queued envelope, and retries the relay once under the same
  message id and idempotency key. Session-id fencing stays strict: the retry
  keeps the exact session id, and replies, forwards and service sends keep their
  original destinations. Conflicts after a prior unconfirmed attempt keep
  their conservative classification.

### Why / context

- The destination fences incarnations before persisting, so a first-attempt
  conflict proves the envelope was never admitted, yet the drain loop
  classified it as a terminal rejection and the message was lost whenever the
  recipient runtime was replaced between resolution and delivery.

### Evidence

- Tier A test-first: red recorded before the fix (the new regression test
  failed on unfixed code expecting delivered, observing rejected). After the
  fix the two-root HTTP federation acceptance fixture passed unchanged.
- The pinned service regression initially observed two relay posts. With the
  session-only guard, the service send was rejected after one post.
- A forwarded send also retried before the forwarding guard. All 14 delivery
  failure tests now pass, including rejection with the original hop intact.

### Links

- <https://github.com/sympoies/nils-cli/issues/4972>
