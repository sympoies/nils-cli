## 2026-12-28 - Retire idle Codex sessions with helpers in separate Linux scopes
<!-- devlog-id: 2026-12-28-issue-5444-idle-split-scope -->

### Result

- Verified Codex idle deletion reuses split recovery on Linux. Plain deletion
  still refuses and names the outside PID, command and cgroup.
- Idle and explicit recovery keep outside helpers separate from pane cgroup
  evidence and recheck the process session before stop, resume and kill.

### Why / context

- A wrapper can move an MCP server into a new user scope without changing its
  process session. The membership check can identify a helper even when the
  runtime marker scan cannot.
- A pidfd still targets a helper after it changes sessions. Reusing the pane
  cgroup list on retry or replay could kill a helper that had already left.

### Evidence

- A synthetic Codex session reproduced the refusal under separate systemd user
  scopes. After the change, the helper stopped and a process from another
  session in its scope survived.
- Five Linux regression tests observed unwanted signals before the repair.
  A pipe barrier confirmed that a helper calling `setsid()` at the journal
  write now receives neither SIGSTOP nor SIGCONT. The helper also survives
  a failed stop followed by retry and a kill-confirmed replay.

### Links

- <https://github.com/sympoies/nils-cli/issues/5444>
