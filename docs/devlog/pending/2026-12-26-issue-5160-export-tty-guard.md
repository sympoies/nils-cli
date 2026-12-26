## 2026-12-26 - refuse to export a provider credential payload to a terminal
<!-- devlog-id: 2026-12-26-issue-5160-export-tty-guard -->

### Result

- agy-cli and codex-cli auth remote export now refuse a terminal stdout with
  usage exit 64, the refusal and --allow-tty on stderr, and no payload on
  either stream, matching claude-cli from #5159.
- The check is shared from nils_common::provider_runtime::remote as
  stdout_accepts_export plus the TTY_REFUSAL message; claude-cli moved onto it
  with its exit code, error code and hint unchanged.
- Both guards run before any refresh, so a refused export renews nothing and
  writes no credential file.
- Piped stdout, stdout redirected to a file, and auth remote pull are
  unchanged; the SSH transport always pipes stdout.

### Why / context

- The export payload carries live access tokens and stdout is its only
  destination, so a mistyped redirect printed the tokens into the terminal and
  into whatever recorded it.
- agy refreshes a due login on the live and the named path, and codex rewrites
  the secret and syncs the active auth under --refresh, so the check had to
  precede both.

### Evidence

- New pseudo-terminal integration tests in crates/agy-cli/tests/remote.rs and
  crates/codex-cli/tests/integration/auth_remote.rs assert exit 64, the hint,
  no payload on either stream, --allow-tty printing, and an unchanged
  credential file after a refusal.
- The shared runner is crates/nils-test-support/src/pty.rs; the claude-cli
  terminal tests moved onto it and still pass.
- The agy-cli and codex-cli READMEs and their regenerated shell completions
  describe --allow-tty; the completion freshness audit passes for all three.

### Links

- Issue #5160
- Precondition #5159
