## 2026-12-18 - Retry macOS merge-group jobs the seat hook refuses at set-up
<!-- devlog-id: 2026-12-18-issue-4913-admission-rejection-retry -->

### Result

- A self-hosted macOS partition job whose job-started hook refuses it at the
  runner set-up step (memory admission floor, exit 78) now counts as a
  transient setup miss, so the merge group retries it in the next wave on the
  other pool instead of counting a real failure. Real failures, refusals on
  hosted runners, and user-step failures are still never retried.

### Why / context

- The refusal happened before any user step ran, but the capacity script only
  allowlisted the `Set up job` manifest error from #4020, so the group waited
  about 45 minutes and dequeued the PR (observed twice on 2026-12-18, the same
  day hosted capacity broke the v1.47.9 tap gate). The seat-side deregistration
  fix narrows the race but does not remove it.

### Evidence

- Tier A: failing fixture tests recorded first from the captured shape of
  merge-group runs 50253603886 and 50261490589, then green with the fix; the
  full capacity contract suite passes; local-fast gate green.

### Links

- <https://github.com/sympoies/nils-cli/issues/4913>
