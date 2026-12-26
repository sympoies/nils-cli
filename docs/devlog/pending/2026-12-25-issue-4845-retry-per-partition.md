## 2026-12-25 - Each macOS partition retries without waiting for the other
<!-- devlog-id: 2026-12-25-issue-4845-retry-per-partition -->

### Result

- full-validation.yml gives each macOS partition its own chain of retry plan
  and retry jobs; job display names are unchanged, so release reuse, the
  nightly tracker and the capacity matcher read old and new runs alike.

### Why / context

- One matrix job made the plan wait for both partitions, so a partition no
  hosted runner took was retried only after the other one had run to the end.
  Trade-off: a partition can now be retried while the other one later fails;
  the queue gate still ends at the first real failure.

### Evidence

- scripts/ci/tests/macos-retry-chains.test.cjs replays the job graph and failed
  on the previous workflow; actionlint 1.7.12 passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4845>

### Follow-ups

- Read the time from a missed partition to its retry start from real merge
  groups.
