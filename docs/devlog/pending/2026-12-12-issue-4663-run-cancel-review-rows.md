## 2026-12-12 - run cancel folds the #4661 review rows: deleted-fork ownership refusal and a pinned receipt contract
<!-- devlog-id: 2026-12-12-issue-4663-run-cancel-review-rows -->

### Result

- forge-cli run cancel now deserializes a deleted-fork run's null
  head_branch/head_repository instead of failing as cancel_response_invalid,
  and the ownership fence refuses such runs as run_pr_mismatch, fail closed
  before any write; a hermetic test pins that a failed receipt read after the
  successful cancel write is recorded in receipt.receipt_error and never fails
  the command.

### Why / context

- Issue #4663 folds the two non-blocking review rows from #4661 (reviewed head
  eaa4ba41) into one small PR: the receipt_error contract had no test that
  failed under a propagating observe_once(...)?, and missing run head fields
  misreported a deleted fork as an invalid provider response.

### Evidence

- Test-first red to green: the deleted-fork test failed on the base
  (cancel_response_invalid) and passes after the change; recorded with
  test-first-evidence, baseline bound to a9097d4c7. The receipt test was
  mutation-verified: a propagating observe_once(...)? turns it red while the
  other 9 tests stay green.
- cargo test -p nils-forge-cli --test integration run_cancel: 10 passed, 0
  failed. Full nils-forge-cli package suite: 2641 passed, 0 skipped. local-fast
  gate: green (exit 0).

### Links

- <https://github.com/sympoies/nils-cli/issues/4663>
- <https://github.com/sympoies/nils-cli/issues/4661>
