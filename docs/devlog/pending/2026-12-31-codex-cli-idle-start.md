## 2026-12-31 - Observe idle Codex startup in plain tmux
<!-- devlog-id: 2026-12-31-codex-cli-idle-start -->

### Result

- A fresh promptless Codex CLI session can accept its first guarded send before
  any turn has run.

### Why / context

- Only the managed app-server gets a thread/start response. Plain tmux needs
  the styled empty composer and complete footer before settling the observed
  startup revision.

### Evidence

- The CLI regression failed on starting and passed with waiting. A live guarded
  send submitted once and recorded a single completed turn.

### Links

- <https://github.com/sympoies/nils-cli/issues/5589>
