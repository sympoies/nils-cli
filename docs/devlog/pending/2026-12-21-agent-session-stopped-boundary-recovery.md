## 2026-12-21 - Make stopped restart boundaries diagnosable
<!-- devlog-id: 2026-12-21-agent-session-stopped-boundary-recovery -->

### Result

- Restart and resume report verified survivor identities and direct owners to
  guarded recovery of populated cgroups.

### Why / context

- An unmarked cgroup occupant could leave an otherwise idle session stopped
  with no actionable error.

### Evidence

- The focused resume refusal assertion reproduced the missing recovery hint
  before the change and passed after it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4998>
