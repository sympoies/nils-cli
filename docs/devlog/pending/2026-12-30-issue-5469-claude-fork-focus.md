## 2026-12-30 - Keep managed Claude input on the bound conversation
<!-- devlog-id: 2026-12-30-issue-5469-claude-fork-focus -->

### Result

- Interactive launches disable agent view. A focused /fork composer appears as
  an identity-hidden switch and blocks guarded input and mailbox delivery.
- Panes already running at upgrade can still switch conversations unnoticed.
  Guarded sends and mailbox wakes continue unless a switch is observed.
  Restart the session to disable agent view. No automatic restart occurs.

### Why / context

- The background supervisor can replace the process behind a pane. A fork can
  instead redirect input within the same process, so the main conversation can
  still appear idle.

### Evidence

- Claude Code 2.1.354 in an isolated terminal kept the interactive session
  visible as idle, busy and waiting to a separate agents --json reader. The
  launch and fork projection assertions both failed before the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5469>
