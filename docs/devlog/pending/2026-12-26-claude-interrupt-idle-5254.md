## 2026-12-26 - Settle interrupted Claude turns after idle confirmation
<!-- devlog-id: 2026-12-26-claude-interrupt-idle-5254 -->

### Result

- Both activity hook paths preserve Interrupt as a candidate for the exact open
  turn. Idle confirmation closes outstanding calls and records an interrupted
  outcome.

### Why / context

- Claude Code 2.1.354 emits Interrupt without a tool result or Stop after a
  terminal permission denial. Later work must still invalidate the candidate.

### Evidence

- Isolated Claude Code probes distinguished denial with feedback from a
  turn-ending denial. The regression failed on main with Unknown instead of
  Waiting after native idle.

### Links

- <https://github.com/sympoies/nils-cli/issues/5254>
