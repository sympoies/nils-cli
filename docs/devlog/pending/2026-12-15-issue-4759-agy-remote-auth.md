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
  1.5.30 binary and is confirmed only by the live check on the PR (#4759).

### Evidence

- TODO
