## 2026-12-29 - Verify exact-head review exceptions and quick review
<!-- devlog-id: 2026-12-29-review-exception-admission -->

### Result

- An explicit delivery request binds successful required checks and an
  authenticated owner to an eligible comparison. Low-risk reviews persist a
  one-repair limit.

### Why / context

- No-review receipts must survive retry without authorizing a moved head.
  Independent provider convergence controls must preserve tier admission on
  direct and queued merges.

### Evidence

- CLI fixtures cover policy refusal, provider role, generated CI evidence,
  receipt readback, low repair stops and opt-out guards through both merge
  routes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250>
