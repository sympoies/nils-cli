## 2026-12-10 - Carry a review-loop ledger across a verified content-neutral rebase
<!-- devlog-id: 2026-12-10-issue-4563-review-loop-rebase -->

### Result

- forge-cli pr review-loop observe accepts a forge-cli.review-loop-rebase.v1
  envelope that appends one review-loop-rebase record moving only the reviewed
  head. Neither base is caller-chosen: old_base must be the unique merge base
  of the reviewed head and the recorded review base (the latest rebase's
  new_base, else the assignment base_sha), new_base the unique merge base of
  the new head and the provider base tip, and the PR must still target the
  assigned base branch. Local git objects then prove the rebase: ancestry of
  both ranges and of the bases, a clean merge-tree replay equal to the new
  head's tree, and an identical git patch-id --stable. Round, budgets,
  findings and extensions are unchanged; a hard stop or an open blocking
  finding refuses the rebase.
- A content-changing, conflicted or unproven rebase fails as
  review_rebase_invalid with a rebase_carry reason and appends nothing. The
  round-limit and extend descent refusals now name the rebase path.

### Why / context

- A rebased PR head could not continue its review loop: a plain observe spent a
  repair round (hitting the round limit on a long loop) and extend refused the
  head because it did not descend from the ledger head.

### Evidence

- Seven new integration tests on hermetic local git fixtures failed before the
  change (round-limit and descent reproduced) and pass after it, including a
  forged rehashed record refused on read-back, caller-chosen or rewound bases,
  a retargeted PR, and a chained second rebase.

### Links

- <https://github.com/sympoies/nils-cli/issues/4563>

### Follow-ups

- Handoff admission at a rebased head (PR2 of the issue).
