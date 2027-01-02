## 2027-01-02 - Read compressed Codex rollouts during archive import and reconcile
<!-- devlog-id: 2027-01-02-archive-compressed-codex-rollouts -->

### Result

- Both commands read compressed rollouts in active and archived sessions. They
  report skipped files by reason and discard all rows from each failed stream.

### Why / context

- Codex can replace a plain rollout with a Zstandard stream. The thread and
  turn keys stay the same, so a change of representation must not add rows
  again.

### Evidence

- The archive_codex_files CLI tests failed in four cases before the change. All
  seven passed with the streaming reader, including a batch removal and
  failures after valid rows.

### Links

- <https://github.com/sympoies/nils-cli/issues/5126>
