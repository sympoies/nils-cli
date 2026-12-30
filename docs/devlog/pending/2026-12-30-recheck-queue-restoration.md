## 2026-12-30 - Keep the restart refusal when queue restoration fails
<!-- devlog-id: 2026-12-30-recheck-queue-restoration -->

### Result

- A failed attempt to restore a queued account switch leaves the recheck state
  and restart diagnostic intact. The message includes the restoration error
  code and warns that the switch may still be cancelled.

### Why / context

- The guarded restart cancels a pending switch before relaunch to keep the
  current account. A later storage error could hide both the restart outcome
  and the risk of a persistent cancellation.

### Evidence

- The missing-record fixture initially returned session-not-found. All 32
  focused recheck tests then passed, including the cancelled exit dialog with
  turn_busy.

### Links

- <https://github.com/sympoies/nils-cli/issues/4720>
