## 2026-12-30 - agent-session uses one tmux server across nested and plain shells
<!-- devlog-id: 2026-12-30-agent-session-tmux-routing -->

### Result

- The CLI clears the inherited TMUX before dispatch and preserves TMUX_TMPDIR
  and the configured tmux executable. Plain text and key sends check the
  selected session's ID, state directory and launch ID before writing.

### Why / context

- A start inside a custom server could succeed there while the printed attach
  command looked for the session on the default socket. A same-named session
  there could receive input meant for a different launch.

### Evidence

- The attach_environment regression failed at plain attach before the fix. It
  now attaches, sends text, reads it back and deletes the live target on
  private sockets. A second regression reproduced a paste into an unrelated
  pane and now verifies that both text and Enter leave that pane unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/5420>
