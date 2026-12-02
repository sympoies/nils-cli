## 2026-12-02 - Settle terminal Claude tool calls
<!-- devlog-id: 2026-12-02-settle-terminal-tool-calls -->

### Result

- Close guard-refused and oversized tool calls and record verified turn-end
  closure.

### Why / context

- A missing result hook left idle session operations blocked after a tool call
  ended.

### Evidence

- Dispatcher activity and idle-delete regression tests cover terminal calls and
  a busy provider.

### Links

- <https://github.com/sympoies/nils-cli/issues/4369>
