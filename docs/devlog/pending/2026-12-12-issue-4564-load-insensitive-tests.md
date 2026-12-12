## 2026-12-12 - agent-session: make the cleanup-budget and recovery tests load-insensitive
<!-- devlog-id: 2026-12-12-issue-4564-load-insensitive-tests -->

### Result

- The codex notice cleanup-budget integration test drops its wall-clock floor
  while keeping every behavioral assertion, and a new in-process unit test pins
  the expired-budget refusal (pasted text preserved, nothing submitted)
  deterministically via the clear_pasted_until seam.
- The provider prompt recovery test waits on a watch-channel progress predicate
  instead of 5 s wall-clock gates, keeping every count assertion.
- No production behavior changes: clear_pasted is a byte-identical
  extract-method seam and the timing constants are unchanged.

### Why / context

- Both tests measured host scheduling, not a product contract: under load a
  slow tmux call aborts cleanup below the 15 s floor and a delayed provider
  pool starves the spin past the 5 s gates, so merge-queue run 48370269022
  flaked with no product regression.

### Evidence

- At the base commit a 1.1 s fixture-delay injection fails the old test at the
  elapsed assertion while the renamed test passes.
- The mutation check (clear_pasted_until ignoring its deadline) flips the
  unit-test receipt, so the regression is still caught.
- 13/13 targeted consecutive runs green, both load injections pass the fixed
  tests, the three affected tests passed on first attempt in all 10 consecutive
  full-crate runs under parallel load, and the local-fast gate is green.

### Links

- <https://github.com/sympoies/nils-cli/issues/4564>
