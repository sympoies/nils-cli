## 2027-01-01 - Archive an unsaved Codex login before replacing it
<!-- devlog-id: 2027-01-01-codex-unsaved-login-archive -->

### Result

- `auth use` and `auth login` archive a login in `recovery/` when the
  replacement would lose its refresh token. `--discard-unsaved` skips the
  archive. A login that cannot be protected stays in place.

### Why / context

- A matching identity does not prove that a login is saved. The upstream
  program can rotate the token after the last save, `auth login` does not sync,
  and a sync can refuse a copy. The rule therefore compares tokens and refresh
  times.

### Evidence

- Four synthetic cases lost the token before the change: no stored copy for
  each command, a refused sync, and a rotated token. Tests also inject an
  unreadable login, a failed archive, a refused lock, a concurrent rotation and
  an interrupted login.

### Links

- Refs #4638
