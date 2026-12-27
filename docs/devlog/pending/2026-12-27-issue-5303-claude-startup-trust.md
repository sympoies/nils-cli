## 2026-12-27 - Carry over exact folder trust for isolated Claude launches
<!-- devlog-id: 2026-12-27-issue-5303-claude-startup-trust -->

### Result

- Private Claude state seeds onboarding and imports only a matching folder
  trust decision. Account changes are refused before a switch can strand the
  conversation.

### Why / context

- Empty state prompted on every start, and a queued account conflicted with the
  private history directory.

### Evidence

- Claude Code 2.1.354 reproduced the first-run dialog in a disposable home.
  Launch and idle-switch fixtures reproduced both failures before repair.

### Links

- <https://github.com/sympoies/nils-cli/pull/5333>
