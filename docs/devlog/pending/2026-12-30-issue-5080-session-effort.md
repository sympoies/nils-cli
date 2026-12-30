## 2026-12-30 - Keep session effort and model choices across relaunches
<!-- devlog-id: 2026-12-30-issue-5080-session-effort -->

### Result

- Restart, resume and account-switch launches reuse the observed effort and
  model choices of the bound session.

### Why / context

- A resolved model can come from an alias. Recording whether the provider
  reported a choice lets the alias resolve again on the next launch.

### Evidence

- Captured a provider receiving high instead of medium before the fix. The
  restart, resume and account-switch regressions passed after the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5080>
