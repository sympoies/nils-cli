## 2026-12-15 - Removal probes for large dirty checkouts gain an injectable bounded budget
<!-- devlog-id: 2026-12-15-issue-4780-removal-probe-budget-injection -->

### Result

- git-cli worktree safe removal/restore now takes its bounded removal-probe
  budget per process from NILS_GIT_CLI_REMOVAL_PROBE_TIMEOUT_SECONDS, clamped
  to 1..600 seconds with the 15-second default unchanged, so a legitimate
  preserve/restore of a large tracked dirty checkout no longer fails on a slow
  host.
- The process supervisor capability-channel deadline acceptance cap now
  references the same shared constant (removal_lease::MAX_REMOVAL_PROBE_BUDGET
  = 600s) instead of the 30s snapshot timeout, so an injected budget above 30s
  actually runs instead of failing opaquely.
- The 36k-entry dirty-worktree integration test injects the maximum accepted
  budget for both remove and restore, making its outcome independent of runner
  speed; the clean sibling test stays unchanged under the default budget.

### Why / context

- A loaded hosted macOS runner could not preserve/restore a 36k-entry tracked
  index inside the fixed 15s probe deadline, so
  worktree::safe_removal_large_tracked_index_dirty_worktree_is_not_refused
  failed with dirty-checkout-timeout and ejected merge-queue groups (#4780).
- Testing the injectable budget exposed a latent bug: the supervisor decode
  rejected any capability-channel deadline with more than 30s remaining before
  spawning the probe, surfacing as dirty-checkout-resource-unavailable rather
  than a timeout, which made budgets above 30s unreachable.
- The acceptance cap and the probe clamp share one constant so they cannot
  diverge; the constant lives in removal_lease.rs because
  dirty_checkout_adoption.rs is size-baselined and cannot grow.

### Evidence

- Pre-fix reproduction recorded first: a scratch 1ms budget expired at the
  earliest probe with the same dirty-checkout-timeout reason code CI saw; the
  test-first evidence record keeps the red and green run logs for the PR.
- Post-fix on Linux: both large-index integration tests pass with the injected
  600s budget (dirty test 74.4s); library dirty_checkout_adoption suite 112
  passed; integration worktree suite 82 passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4780>

### Follow-ups

- The product default of 15s can still refuse a large-worktree restore on very
  slow hosts; the environment override mitigates it and a non-blocking
  suggestion will be tracked on the issue.
