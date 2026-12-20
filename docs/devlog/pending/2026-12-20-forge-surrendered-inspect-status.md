## 2026-12-20 - forge-cli: surrendered review handoffs keep their released inspect status
<!-- devlog-id: 2026-12-20-forge-surrendered-inspect-status -->

### Result

- `pr review-handoff inspect` now reports `status: surrendered` for a
  surrendered handoff even when the provider base has drifted; previously base
  drift took precedence and reported `review-scope-changed`, so released
  assignments could look active to status-gated tooling.

### Why / context

- Issue #4872: surrender deliberately retains the old base scope, so after main
  advanced, inspect reported `review-scope-changed` for a surrendered handoff.
  Downstream tooling gated on the status string refused to close the old
  reviewer session or open a replacement, and only `recover` cleared the
  deadlock. The released state now outranks the base-drift display; the drift
  stays visible through the payload's `base_sha`.

### Evidence

- cargo test -p nils-forge-cli --test integration pr_review_handoff: the family
  passes (197 tests), including the new regression test recorded red before the
  fix (inspect returned review-scope-changed) and green after.

### Links

- Refs #4872
