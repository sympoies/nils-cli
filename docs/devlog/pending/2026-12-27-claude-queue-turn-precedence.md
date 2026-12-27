## 2026-12-27 - Keep late Claude turns distinct from stale queue attachments
<!-- devlog-id: 2026-12-27-claude-queue-turn-precedence -->

### Result

- A whole turn can bind to its request after an unrelated paste. A queue
  timestamp from before dispatch prevents a late attachment from confirming a
  resend.

### Why / context

- A transcript offset dates the append, while the provider timestamp dates the
  queued input. Checking only the current paste also hid earlier exact turns.

### Evidence

- Both receipt tests failed before the change and passed after it, including
  the history binding and transport counts.

### Links

- <https://github.com/sympoies/nils-cli/pull/5347#pullrequestreview-6517730134>
