## 2027-01-01 - Report a session being created as unknown instead of stopped
<!-- devlog-id: 2027-01-01-issue-5653-launch-window -->

### Result

- `list`, `glance` and `serve` report `unknown` while a create, resume or
  restart waits for its tmux session. The board keeps such a session `live`
  without messaging support.

### Why / context

- The record is written before the tmux session exists. A reader that saw no
  tmux session called the new session stopped, and automation treated it as
  dead.
- The launch owns the session record lock. The kernel releases it when the
  process dies, so an abandoned launch is recognised without a timeout and
  settles to a failed startup.

### Evidence

- Before the fix, `list` and `serve` returned `stopped` while a stub tmux held
  `new-session` for a start, a resume and an HTTP create.
- Killing the owner in that window gives `stopped` with a failed startup, also
  from a restarted daemon.

### Links

- <https://github.com/sympoies/nils-cli/issues/5653>
