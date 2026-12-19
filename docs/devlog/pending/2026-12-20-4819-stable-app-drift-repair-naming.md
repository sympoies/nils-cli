## 2026-12-20 - macos-agent doctor names the stable app drift case and its repair
<!-- devlog-id: 2026-12-20-4819-stable-app-drift-repair-naming -->

### Result

- The backend drift check now names which case applies - the stable app matches
  the previous receipt, or matches neither receipt - and the repair for that
  case: macos-agent backend rollback then backend install, or move the stable
  app aside then backend install. Two integration fixtures cover both cases,
  each reaching a passing doctor --strict after the named repair.

### Why / context

- Issue sympoies/nils-cli#4819 reported that in the drifted state no supported
  command names the repair, so operators had to hash the stable app against
  both receipts by hand. Classification sits where the drift is detected (the
  shared verify path), so doctor, backend verify, and exec all surface the same
  guidance. An unreadable previous receipt cannot authorize a rollback, so it
  falls into the move-aside repair, which works regardless of the previous
  receipt.

### Evidence

- cargo test -p nils-macos-agent passed (193 tests, exit 0), including the two
  backend::stable_app_drift fixtures; the red run before the fix is retained in
  the task evidence record.

### Links

- <https://github.com/sympoies/nils-cli/issues/4819>
