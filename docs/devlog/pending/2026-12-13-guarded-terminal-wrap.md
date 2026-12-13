## 2026-12-13 - Recover guarded Claude pastes across terminal wraps
<!-- devlog-id: 2026-12-13-guarded-terminal-wrap -->

### Result

- Guarded sends verify terminal wraps before Enter, counted cleanup or explicit
  one-shot recovery.

### Why / context

- Terminal continuation rows can start at column zero. Treating them as
  indented renderer rows stranded a refused paste and blocked later sends.

### Evidence

- A modeled 90-character paste reproduced blocked admission on the next key.
  The regression now verifies empty cleanup and subsequent delivery, plus
  recovery when deletion is ignored.

### Links

- <https://github.com/sympoies/nils-cli/issues/4599>
