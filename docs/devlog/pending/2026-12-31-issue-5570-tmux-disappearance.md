## 2026-12-31 - Verify a missing tmux session before inferring an exit
<!-- devlog-id: 2026-12-31-issue-5570-tmux-disappearance -->

### Result

- Inventory checks the recorded pane independently. A matching live launch can
  clear its inferred exit marker while preserving journal history and allowing
  a later real exit.

### Why / context

- The inventory belongs to one tmux server. An unrelated server can return a
  complete list that omits a live pane.
- The pane runs the held launch shell while the provider runs as its child.
  macOS can hide that shell's environment, so launch records now include the
  kernel start time in the existing optional field to distinguish PID reuse.
- A tmux respawn can keep the pane ID and launch environment while replacing
  the process. When macOS has a saved start time, the probe must match both
  PID and start before graceful shutdown saves the identity or sends Ctrl-C.
  Records without a start keep that field absent for broker comparisons.

### Evidence

- On the pre-fix revision, a private two-server regression projected a
  synthetic agy turn as failed with a completion time earlier than its start.
- The macOS respawn regression recorded a replacement PID and a Ctrl-C request
  before the fix. It now observes a refusal, unchanged evidence and no input.

### Links

- <https://github.com/sympoies/nils-cli/issues/5570>
