## 2026-12-15 - Show Codex user shell commands in history
<!-- devlog-id: 2026-12-15-issue-4782-codex-shell-history -->

### Result

- Codex user shell executions appear as paired command and output rows with the
  existing shell_command fields and text limits.

### Why / context

- A console can display both providers consistently while model tool calls keep
  their existing classification.

### Evidence

- 39 focused agent-session tests passed, including HTTP paging and Unicode
  truncation. The fixture passed validation against the unchanged schema.

### Links

- <https://github.com/sympoies/nils-cli/issues/4782>
