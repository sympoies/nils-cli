## 2026-12-15 - Keep provider stderr visible after the pane closes
<!-- devlog-id: 2026-12-15-issue-4800-provider-exit-logs -->

### Result

- Local session logs expose the bounded, redacted stderr tail alongside a
  non-zero exit status when no app-server diagnostic exists.

### Why / context

- A provider can stop after create returns. Its launcher already saved stderr,
  but the reader checked only the separate app-server file before returning the
  status.

### Evidence

- A real tmux regression reproduced the missing reason after a successful
  Claude fixture launch on the unchanged implementation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4800>
