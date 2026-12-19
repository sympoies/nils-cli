## 2026-12-18 - Isolate named agy access-only transfers and exhaustion checks
<!-- devlog-id: 2026-12-18-issue-4910-agy-transport -->

### Result

- Named SSH pulls install a separate HOME per nickname. The named usage probe
  runs with access only.

### Why / context

- Dispatchers need to check and distribute a saved account without switching
  either live login.

### Evidence

- cargo test -p nils-agy-cli passed all 50 tests including the fixture SSH
  round trip, failed renewal and named usage checks.

### Links

- <https://github.com/sympoies/nils-cli/issues/4910>
