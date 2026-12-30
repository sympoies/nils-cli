## 2026-12-30 - Retain dropped input across a failed Claude account switch
<!-- devlog-id: 2026-12-30-claude-switch-dropped-input -->

### Result

- The account view reports unanswered deliveries after a verified stop even if
  the replacement launch fails. Reselecting the original account keeps the
  report through its first launch.

### Why / context

- Cancelling the queued account used to discard the only record of input the
  stopped runtime could no longer answer.

### Evidence

- Both failure cases reproduced before the fix. All 51 focused account and
  switch tests passed afterward.

### Links

- <https://github.com/sympoies/nils-cli/issues/5211>
