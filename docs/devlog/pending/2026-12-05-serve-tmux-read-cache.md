## 2026-12-05 - Coalesce serve tmux reads
<!-- devlog-id: 2026-12-05-serve-tmux-read-cache -->

### Result

- Serve shares short-lived tmux inventory and pane read results across
  concurrent requests.

### Why / context

- Bounded refreshes reduce repeated process launches while guarded input
  continues to probe live state.

### Evidence

- Synthetic concurrent requests reduced list invocations from 12 to 1 and
  glance invocations from 36 to 3; admission freshness is covered by a pane
  change test.

### Links

- <https://github.com/sympoies/nils-cli/issues/4471>
