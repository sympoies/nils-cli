## 2026-12-29 - Observe the Codex terminal behind the app server
<!-- devlog-id: 2026-12-29-issue-5474-codex-pane-response -->

### Result

- A stalled Codex TUI can report an unresponsive pane and a submit event while
  its app server remains available.

### Why / context

- A guarded terminal key could reach the TUI, but response tracking excluded
  its runtime kind. Earlier Codex fixtures used the plain tmux runtime.

### Evidence

- The synthetic app-server submit stayed waiting before the fix. All six
  response tests passed afterward, including working and responsive panes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5474>
