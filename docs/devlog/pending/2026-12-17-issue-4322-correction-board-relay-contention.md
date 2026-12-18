## 2026-12-17 - Correction: board relay contention fixture waits for transient lock holders
<!-- devlog-id: 2026-12-17-issue-4322-correction-board-relay-contention -->

### Result

- Correction for the folded entry 2026-11-30-board-relay-contention-flake (Make
  the board relay registry contention test deterministic), whose Evidence
  section carried the - TODO placeholder through the v1.46.4 fold.
- The real validation for that change (PR #4275): the new regression test
  failed before the fix (-1 vs 0 on the lock attempt) and passes after; the
  registry_contention tests passed 50 consecutive runs; the local-fast gate
  passed; the hosted agent-session tempdir probe was green at the PR head
  (required checks 4/4).

### Why / context

- Merged fragments and month entries are immutable, so a correction entry is
  the required route; the placeholder reached the fold because no check refused
  it (#4322).

### Evidence

- PR #4275 Test plan records the red-before-fix observation, the 50 consecutive
  registry_contention runs, the local-fast gate, and the hosted probe result
  read from pr checks.

### Links

- <https://github.com/sympoies/nils-cli/pull/4275>
- <https://github.com/sympoies/nils-cli/issues/4322>
