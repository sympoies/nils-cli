## 2026-12-27 - Keep direct Codex launches out of the shared daemon
<!-- devlog-id: 2026-12-27-isolate-codex-daemon -->

### Result

- Direct interactive launches check root help for `--no-daemon` on each start,
  resume and restart. A missing capability produces a sharing warning.

### Why / context

- A shared process can retain a deleted session’s identity. Codex 0.180.0
  rejects this option with `--remote`, so the session-owned proxy omits it.

### Evidence

- A fake Codex in private tmux sessions reproduced a refused shell command
  after deleting the first session. The next session, resume and restart now
  use their own identities.

### Links

- <https://github.com/sympoies/nils-cli/issues/5394>
