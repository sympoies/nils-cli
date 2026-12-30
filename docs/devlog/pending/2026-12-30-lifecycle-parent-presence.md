## 2026-12-30 - Resolve lifecycle parents by exact session references
<!-- devlog-id: 2026-12-30-lifecycle-parent-presence -->

### Result

- The native writer checks local parent presence by ID and creation time under
  either machine label. A stored orphan can be detached at the exact revision
  even after ID reuse.

### Why / context

- A machine label can differ between local sessions. A parent lost during
  admission must stop the effect, while an ID already reused at inspection
  names a different session.

### Evidence

- Before the fix, isolated HTTP tests reproduced a successful clear after
  parent removal and a refused clear after earlier ID reuse, both at revision
  zero.

### Links

- Refs #4883
