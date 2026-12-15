## 2026-12-15 - agent-session launch-env start replay via a receipt digest
<!-- devlog-id: 2026-12-15-issue-4247-launch-env-replay -->

### Result

- An exact resubmission of a successful agent-session start --via-console that
  carried launch-env switches now replays the recorded success (exit 0, one
  create) instead of exiting 20 with launch-env-unconfirmed; the start receipt
  stores only a digest of the launch-env request, never its keys or values, and
  a resubmission with different launch-env values stays a typed
  console-start-operation-conflict. If the created session omits or changes
  the requested switches, the daemon records launch-env-unconfirmed and an
  exact retry repeats exit 20 with the original session ID.

### Why / context

- Receipts never store launch-env values, so the CLI replay comparison against
  receipt session metadata always differed and re-typed a successful replay as
  created_with_errors (issue 4247). A content digest recorded at receipt
  creation restores the comparison without storing secrets; the
  coordination-runtime spec now keys the created_with_errors start signal on
  exit 20 plus details.outcome and limits failure_code to reconciliation
  results, matching the 4245 contract.

### Evidence

- Red-first test-first evidence recorded against the base commit: the new
  resubmission test failed its expected assertion before any production edit
  (the second run exited 20 with launch-env-unconfirmed instead of replaying
  exit 0), then passed after the fix.
- Review regression reproduced before repair (retry exited 0 instead of 20).
  Focused board_relay target after repair: 91/91 passed, including the
  independent digest check and replay with altered or missing receipt data.
- Before review repair, `--local-fast` passed: 4016 agent-session tests (4 skipped),
  doc-tests and package checks ok, run with the ambient ANTHROPIC_* provider
  variables removed (CI-equivalent clean provider environment).

### Links

- <https://github.com/sympoies/nils-cli/issues/4247>
