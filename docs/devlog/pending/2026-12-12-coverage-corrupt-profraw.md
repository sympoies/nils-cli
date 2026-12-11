## 2026-12-12 - macOS coverage partition drops unreadable profiles
<!-- devlog-id: 2026-12-12-coverage-corrupt-profraw -->

### Result

- The partition lane runs cargo llvm-cov nextest --no-report,
  scripts/ci/prune-corrupt-profraw.sh removes and names each unreadable profile
  (log, annotation, step summary), then cargo llvm-cov report runs; the step
  fails when no readable profile remains.

### Why / context

- One truncated .profraw failed the macOS coverage partition lane after every
  test passed.

### Evidence

- scripts/ci/tests/prune-corrupt-profraw.test.sh covers dropped, clean,
  all-corrupt and empty sets.

### Links

- sympoies/nils-cli#4634

### Follow-ups

- The test process that writes the truncated profile is still unidentified; the
  dropped-file list names it if it recurs.
