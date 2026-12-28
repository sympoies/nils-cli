## 2026-12-28 - Retire idle Codex sessions with helpers in separate Linux scopes
<!-- devlog-id: 2026-12-28-issue-5444-idle-split-scope -->

### Result

- Verified Codex idle deletion reuses split recovery on Linux. Plain deletion
  still refuses and names the outside PID, command and cgroup.

### Why / context

- A wrapper can move an MCP server into a new user scope without changing its
  process session. The membership check can identify a helper even when the
  runtime marker scan cannot.

### Evidence

- A synthetic Codex session reproduced the refusal under separate systemd user
  scopes. After the change, the helper stopped and a process from another
  session in its scope survived.

### Links

- <https://github.com/sympoies/nils-cli/issues/5444>
