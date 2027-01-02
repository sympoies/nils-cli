## 2027-01-02 - Keep the restart launch stage after manual recovery
<!-- devlog-id: 2027-01-02-restart-launch-stage -->

### Result

- The lifecycle journal keeps the failed generation’s startup stage and code
  when a replacement exits before readiness.

### Why / context

- The launcher and a running provider can both return 127. A successful exec
  drops the launcher trap, and a later resume replaces the startup files.

### Evidence

- An isolated tmux fixture reproduced the same status for a missing
  interpreter, an absent provider and an explicit exit 127 with both Claude and
  Codex.

### Links

- <https://github.com/sympoies/nils-cli/issues/3966>
