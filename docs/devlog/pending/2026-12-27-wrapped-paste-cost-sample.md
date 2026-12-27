## 2026-12-27 - Check a slow tmux estimate before refusing a wrapped paste
<!-- devlog-id: 2026-12-27-wrapped-paste-cost-sample -->

### Result

- The Claude send guard checks an unaffordable estimate once more when all
  three command timeouts fit in the remaining budget. Identity errors still
  stop the send immediately.

### Why / context

- One 600 ms delay in three successful reads projects at least 18 seconds for
  90 calls. This could refuse a healthy send before pasting anything.

### Evidence

- The isolated delay reproduced the refusal on the original gate. The corrected
  gate admitted it with 15 seconds available and refused it with three. All
  five slow_tmux cases passed unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4852>
