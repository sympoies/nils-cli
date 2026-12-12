## 2026-12-12 - forge-cli run cancel cancels a superseded workflow run at a fenced PR head
<!-- devlog-id: 2026-12-12-issue-4283-run-cancel -->

### Result

- `forge-cli run cancel <run-id> --pr <n> --expected-head <sha>` cancels one
  superseded GitHub workflow run, fenced by the PR current head
  (pr_head_mismatch), run ownership (run_pr_mismatch), and a superseded-only
  check (run_is_current_head, no override). A run that already completed is a
  no-op (already_completed). Only the /cancel endpoint is used, never
  /force-cancel, the single write is never replayed, and bounded receipt reads
  report cancelled, completed, or pending without ever failing the command on a
  receipt-read error.

### Why / context

- Issue #4283: operators need a manual, identity-audited way to cancel one
  stuck superseded workflow run without racing a concurrent push into
  cancelling the wrong run. Implemented per the architect spec card in the
  issue comments.

### Evidence

- Test-first red to green on 8 hermetic integration tests in
  crates/forge-cli/tests/integration/run_cancel.rs, recorded with
  test-first-evidence; targeted run_rerun and operation_effect regression: 22
  passed.
- Full nils-forge-cli package suite: 2639 passed, 0 failed. Local-fast gate:
  every phase green except the workspace tempdir-leak-probe lane, which stops
  on two nils-agent-session serve tmux tests failing deterministically on the
  author host (nils-forge-cli has no dependency edge in nils-agent-session;
  same-lane host limitation recorded for PR #4505 and the issue #4630
  fragment); GitHub CI runs the lane on clean runners.

### Links

- <https://github.com/sympoies/nils-cli/issues/4283>
