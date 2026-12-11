## 2026-12-11 - claude-cli auth refresh keeps a rotated login after a failed login
<!-- devlog-id: 2026-12-11-claude-refresh-keeps-rotated-login -->

### Result

- When `claude auth login` times out, overflows its output limit, or exits
  non-zero after it already rotated the login, `claude-cli auth refresh` still
  reports the failure but no longer drops the new tokens with the temporary
  config dir. A rotated login whose recorded account matches the profile is
  saved to it under the held store lock; an unverified or different-account
  login goes to the existing 0600 `<profile>.refresh-quarantine` file.

### Why / context

- The server may already have retired the stored refresh token, so discarding
  the rotated login forced a manual login.

### Evidence

- Tier A RED: new non-zero-exit integration tests and a timeout unit test
  failed before the fix (profile kept the old refresh token, no quarantine).
  After: `cargo test -p nils-claude-cli`, clippy `-D warnings`, and
  `file-size-audit.sh --strict` pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4637>
