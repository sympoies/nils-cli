## 2026-12-13 - pr deliver budgets its provider calls and runs the comparison once
<!-- devlog-id: 2026-12-13-issue-4575-deliver-call-budget -->

### Result

- pr deliver now opts into the provider call ceiling and the GitHub core-budget
  floor: a delivery that reads the whole pull request refuses with exit 69
  (provider_call_budget_exhausted or provider_rate_limit_low) before sending a
  merge once the call ceiling is spent or the core budget is at the floor.
- The test-change comparison the delivery gate admits now carries into the
  merge pr deliver drives, so a 250-source-file delivery runs the comparison
  once instead of twice.
- A budget refusal is settled into the delivery envelope, so a refused
  delivery prints exactly one JSON record (the delivery envelope carrying the
  pull request, its recorded steps, and the refusal) instead of the chain
  envelope followed by a separate settled error.

### Why / context

- pr_deliver built its runner without with_call_budget, so delivery was the one
  whole-pull-request gate with no ceiling; on a 250-source-file PR it ran the
  designated-review comparison twice, once in the delivery gate and once in the
  merge it drove.
- The merge already reuses a carried comparison after re-reading the PR
  subject; deliver now threads its delivery-gate comparison through
  pr_merge::compute_with_clock the same way. Deliver keeps the wall-clock
  budget off (with_call_budget_no_deadline) because it waits for CI up to its
  own --timeout, so a slow but healthy provider is not mistaken for an
  exhausted one.

### Evidence

- Pre-fix red recorded with test-first-evidence record-failing: the
  one-comparison test showed 18 file reads instead of 9, the ceiling test
  completed with a merge instead of exit 69, and the core-floor test hit an
  unscripted provider call instead of provider_rate_limit_low.
- Post-fix the three hermetic deliver tests pass on the 250-file fixture (one
  comparison: 9 file reads and 4 subject reads; ceiling: exit 69 with calls=20
  and no merge; floor: exit 69 provider_rate_limit_low with only the rate-limit
  probe), alongside the 13-test call_budget module and the pr_merge and
  pr_review_handoff suites.
- The refusal output found in review was repaired test-first: both refusal
  tests parse the whole stdout as one JSON record and require it to be the
  delivery envelope carrying data.pr and data.steps, which they did not on the
  earlier heads (a second settled record, then a bare error envelope). They
  pass once the refusal is settled into the rendered delivery envelope.

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/4575>
- Spec: docs/specs/forge-review-state-v1.md#provider-call-budget
