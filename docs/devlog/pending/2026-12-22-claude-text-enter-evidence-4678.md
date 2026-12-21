## 2026-12-22 - Require provider evidence for structured Claude text delivery
<!-- devlog-id: 2026-12-22-claude-text-enter-evidence-4678 -->

### Result

- After empty admission and paste, an unreadable Claude composer permits a
  single Enter. A turn or matching queue observation confirms submission.
  Unknown delivery returns HTTP 409 on the guarded route and 500 on the direct
  route.

### Why / context

- An unreadable pane cannot justify a retry or establish delivery. A plain CLI
  send retains its bounded retry when the paste remains visible.

### Evidence

- All 269 synthetic guarded_send tests passed, including a runtime change after
  paste and both acknowledgement routes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4678>
