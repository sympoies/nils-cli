## 2026-12-15 - agy-cli: access-only remote login and forced file token store
<!-- devlog-id: 2026-12-15-issue-4759-agy-remote-auth -->

### Result

- Added agy-cli auth remote export|pull: the refresh authority exports an
  allowlisted access-only login and replicas install it atomically at mode 600
  over the shared provider transport.
- Every agy invocation now sets AGY_CLI_FORCE_FILE_TOKEN_STORAGE=1 and the
  macOS Keychain code, the keychain-locked state and the hint field are
  removed; saved profiles move to schema v2 and must be re-saved.

### Why / context

- Peers must never hold a refresh token; the variable name comes from the agy
  1.5.30 binary and is unverified on macOS until its live check (#4759).

### Evidence

- A live check on a Linux host passed: agy 1.5.30 ran from an access-only token
  file in a scratch HOME and logged the forced file storage. It failed only
  while the exported access token was already expired, which is why export now
  refreshes an expiring token on the authority first or refuses it.
- Fixture tests cover export, pull, the expiry margin, hostile payloads, a
  login changed during the fetch and the private token directory; the shared
  write_atomic helper has tests for a failed replace and for no fallible step
  after the rename.
- Pending: the macOS check that no Keychain item is written.
