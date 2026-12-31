## 2026-12-31 - Verify a missing tmux session before inferring an exit
<!-- devlog-id: 2026-12-31-issue-5570-tmux-disappearance -->

### Result

- Inventory checks the recorded pane independently. A matching live launch can
  clear its inferred exit marker while preserving journal history and allowing
  a later real exit.

### Why / context

- The inventory belongs to one tmux server. An unrelated server can return a
  complete list that omits a live pane.

### Evidence

- On the pre-fix revision, a private two-server regression projected a
  synthetic agy turn as failed with a completion time earlier than its start.

### Links

- <https://github.com/sympoies/nils-cli/issues/5570>
