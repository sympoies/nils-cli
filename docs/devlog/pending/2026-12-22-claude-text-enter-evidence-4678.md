## 2026-12-22 - Require provider evidence for structured Claude text delivery
<!-- devlog-id: 2026-12-22-claude-text-enter-evidence-4678 -->

### Result

- After empty admission and paste, an unreadable Claude composer permits a
  single Enter. A turn or matching queue observation confirms submission.
  Unknown delivery returns HTTP 409 on the guarded route and 500 on the direct
  route.
- Both routes prove ownership of a lone collapsed paste before each Enter.
  Verified cleanup before any Enter yields a refusal.

### Why / context

- An unreadable pane cannot justify a retry or establish delivery. A plain CLI
  send retains its bounded retry when the paste remains visible.

### Evidence

- The synthetic guarded_send cases cover a runtime change after paste, both
  acknowledgement routes and an 801-character prompt collapsed to one marker.

### Links

- <https://github.com/sympoies/nils-cli/issues/4678>
