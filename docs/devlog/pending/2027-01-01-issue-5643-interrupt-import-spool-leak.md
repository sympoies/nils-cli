## 2027-01-01 - interrupt import test spool leak
<!-- devlog-id: 2027-01-01-issue-5643-interrupt-import-spool-leak -->

### Result

- The agent-memory interrupt import test no longer leaks a spool directory
  beside its archive `TempDir`: `transcript_import_interrupt.rs` resolves the
  archive config with an `archive` subdirectory of the `TempDir`, and a new
  regression test forces a spool fallback and asserts nothing lands beside the
  `TempDir`. Test-only change; no product behavior changes (#5643).

### Why / context

- `spool_dir` in `crates/agent-memory/src/writer.rs` builds the spool path
  with `OsString::push(".spool")`, which concatenates without a path
  separator, so the spool sits beside the archive directory (`<dir>.spool`),
  not inside it. A test that passes a bare `TempDir` path as the archive
  directory therefore leaves `<tempdir>.spool` behind when the `TempDir` is
  dropped.
- The spool directory is created by every accepted `Archive::append`
  (receipts spool before the month write); `import()` writes through
  `append_batch` and does not spool. The leak landed on the live-capture
  seeding in `reconcile_does_not_duplicate_or_change_live_captured_interrupt_rows`,
  which failed the tempdir leak probe once in a full `local-fast` run after
  all tests passed.
- New tests keep the archive directory in a subdirectory of the `TempDir` so
  the spool always stays inside it. `transcript_import.rs` still passes the
  bare path, but it only imports and `import()` never spools, so it cannot
  leak; normalizing that file is tracked separately.

### Evidence

- `a_forced_spool_fallback_stays_inside_the_archive_tempdir` holds the month
  lock, expects `Outcome::Spooled`, then scans the `TempDir`'s parent: before
  the fix it sees the TempDir and its `.spool` sibling; after the fix only the
  TempDir.
- `bash scripts/ci/tempdir-leak-probe.sh -- --profile ci -p nils-agent-memory`
  leaves nothing behind.
