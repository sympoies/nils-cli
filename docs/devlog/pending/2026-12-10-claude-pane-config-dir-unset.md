## 2026-12-10 - agent-session: Claude panes without a session config dir start with it unset
<!-- devlog-id: 2026-12-10-claude-pane-config-dir-unset -->

### Result

- A Claude session whose record has no provider config dir now launches
  (interactive, resume and one-shot run) with CLAUDE_CONFIG_DIR unset: the
  tmux launch passes an empty assignment and the held launch script unsets it
  before the provider starts.

### Why / context

- The idle probe reads the default registry for such a session, but the pane
  inherited CLAUDE_CONFIG_DIR from the tmux server's global environment, so
  Claude could register elsewhere and the probe returned unmatched (#4593
  review, #4591).

### Evidence

- New test `claude_pane_config_dir_comes_only_from_the_session_record` runs a
  real tmux server whose global environment carries another directory; the
  pane saw that directory before the fix and sees it unset after, while a
  record directory still reaches the pane.
