## 2026-12-31 - Keep Claude fork detection independent of dialog borders
<!-- devlog-id: 2026-12-31-issue-5469-claude-fork-dialog-rules -->

### Result

- Guarded sends and permission checks treat a fork as historical only when
  a separate main composer appears below it.

### Why / context

- A session title or a plan separator could displace the fork from the last
  pair of rules even when focus never changed.

### Evidence

- On static panes, both titled permission Enter paths and plan Escape failed
  the zero-delivery assertion before the repair. All three now refuse input.

### Links

- <https://github.com/sympoies/nils-cli/pull/5581>
