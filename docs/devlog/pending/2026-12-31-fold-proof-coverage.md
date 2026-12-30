## 2026-12-31 - Keep LLVM profiles out of the devlog fold fixture
<!-- devlog-id: 2026-12-31-fold-proof-coverage -->

### Result

- The fold fixture excludes root-level LLVM profiles from its commits. Unit
  test failures show the proof step and child stderr while the CLI keeps its
  generic refusal.

### Why / context

- An instrumented devlog running with the cleared environment writes a raw
  profile in the fixture root. Staging it made a valid fold look like an
  unrelated file change.

### Evidence

- On macOS the plain proof passed. Under llvm-cov the detector reported a
  change outside the log, and the only extra path was a .profraw file.
  Excluding it passed all 23 tests in the same selection.

### Links

- <https://github.com/sympoies/nils-cli/issues/5584>
