## 2026-12-11 - codex-cli rate-limit writeback keeps tokens on read failure and under concurrent refresh
<!-- devlog-id: 2026-12-11-codex-writeback-lock -->

### Result

- Writeback no longer rewrites a secret it cannot read or parse; it returns the
  error (reported as writeback-failed) and leaves the file byte-identical.
- Writeback holds a per-account writer lock across re-read, merge of only
  codex_rate_limits, and atomic write, so a refresh holding the same lock is
  never overwritten.
- New `nils_common::secret_file_lock`: exclusive flock on the secret file's
  sibling `.lock` file, about ten seconds of bounded wait, lock files never
  unlinked.

### Why / context

- Before, a read or parse failure fell back to an empty object, so the rewrite
  dropped the access and refresh tokens; and an unlocked read-merge-write could
  overwrite a concurrently rotated refresh token with a spent one.
- The writeback runs on every diag rate-limits call, including periodic
  background usage polls.

### Evidence

- Before the fix, the new writeback tests showed the secret reduced to only
  codex_rate_limits and writeback completing while another writer held the
  account lock; after the fix they pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4635>

### Follow-ups

- Adopt secret_file_lock in every other secret writer (#4636).
