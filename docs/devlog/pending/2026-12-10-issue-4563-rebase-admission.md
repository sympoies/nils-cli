## 2026-12-10 - Re-verify review-loop rebases at handoff admission
<!-- devlog-id: 2026-12-10-issue-4563-rebase-admission -->

### Result

- Handoff admission (review-handoff check, pr merge, pr deliver) re-verifies
  every review-loop-rebase link behind the reviewed head from git objects
  before it accepts a moved base; a forged or content-changing rebase record is
  refused as awaiting_designated_review with rebase_carry=<reason>.
- A verified rebase lineage replaces strict provider-base equality with one
  base scope read, an unchanged assigned base branch and the assigned base on
  the target; a lineage without a rebase keeps strict equality.

### Why / context

- The rebase record added for the review loop was trusted by admission as
  written; a hand-built record with made-up proof facts could carry a
  designated approval across changed content. Stored trees, patch-ids and
  digests are now audit fields only.

### Evidence

- Hermetic integration tests cover a clean rebase reaching final approval with
  the same provider calls as an unrebased admission, content-changing and
  forged records (including behind a scope refresh or an unchanged base), a
  pre-rebase approval, chained rebases with each link re-verified, a base-sync
  merge of a rebased head, missing objects and a retarget.

### Links

- <https://github.com/sympoies/nils-cli/issues/4563>
