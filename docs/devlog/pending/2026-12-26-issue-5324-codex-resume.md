## 2026-12-26 - Preserve applied Codex account evidence during control reconnect
<!-- devlog-id: 2026-12-26-issue-5324-codex-resume -->

### Result

- A stopped Codex source can resume under its original account after control
  loss. Unproven pending bindings point to existing-session resume.

### Why / context

- The daemon fenced input for reconnect while the same runtime was exiting. A
  pending account alone cannot prove a successful login. Resume now checks the
  saved launch, account and revision alongside the independent stop checks.

### Evidence

- An isolated daemon bound a synthetic account, lost its socket and attempted
  reconnect before exit. The original preflight returned exit 65. All nine
  Codex resume integration tests and 147 focused unit tests passed with the
  change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5324>
