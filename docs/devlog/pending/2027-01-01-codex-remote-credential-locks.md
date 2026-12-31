## 2027-01-01 - Serialize remote Codex credential writes
<!-- devlog-id: 2027-01-01-codex-remote-credential-locks -->

### Result

- Pull completes SSH before locking the active login. Export holds its lock set
  through refresh, matching sync and payload capture, then releases it before
  stdout.

### Why / context

- An explicit pull during a local exchange made refresh discard a rotation. The
  timestamp cache also uses basenames, so a refused active copy can share its
  timestamp with the exported secret.

### Evidence

- A paused synthetic exchange reproduced credential-changed before the fix.
  Independent processes now preserve the stored rotation. External holders
  exclude pull under both lock layouts.

### Links

- Refs #4636
