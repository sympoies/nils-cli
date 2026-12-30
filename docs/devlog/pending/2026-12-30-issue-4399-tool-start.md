## 2026-12-30 - Report the oldest outstanding tool start in session activity and board
<!-- devlog-id: 2026-12-30-issue-4399-tool-start -->

### Result

- Expose a single receipt timestamp for correlated Claude calls and managed
  Codex command execution items.

### Why / context

- A quiet progress clock cannot distinguish a long call from a pause. Retaining
  each first receipt lets overlapping calls finish in either order without
  exposing command content.

### Evidence

- An isolated Codex CLI 0.180.0 app-server run paired command start and
  completion by thread, turn and item for exit codes 0 and 1. Provider and
  board fixtures exercised both overlap orders.

### Links

- <https://github.com/sympoies/nils-cli/issues/4399>
