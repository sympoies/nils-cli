## 2026-12-28 - Ignore the session-tmp-sweep line in the concurrent request_log test
<!-- devlog-id: 2026-12-28-5443-request-log-sweep-flake -->

### Result

- The board_relay request_log concurrent test now ignores only the exact
  session-tmp-sweep success line (removed=<usize> retained=<usize>) in the
  post-startup stderr comparison, so the serve's first tmp sweep can land
  before, during, or after the request capture window without failing the test.
  The request-line and prompt-receipt sorted-equality assertions are unchanged,
  and a unit test pins the predicate's exactness.

### Why / context

- tmp_maintenance's first tick is immediate, so its sweep line races the test's
  startup capture and request capture; the exact-output comparison then saw an
  extra line that is not request traffic. Only the success line's shape is
  ignored; warning: session-tmp-sweep-failed and all other unexpected lines
  still fail the test.

### Evidence

- Red reproduced by temporarily delaying the first sweep tick by 1s
  (uncommitted product change, reverted): the un-fixed test failed at
  request_log.rs:199 with the extra line session-tmp-sweep: removed=0
  retained=0 (exit 101). With the fix, all 5 request_log tests pass under the
  same forced delay, and the concurrent test passed 50 consecutive runs on the
  clean tree. cargo fmt --check clean; test-shell-portability-audit passes
  (1947 files) on a pristine export of the branch HEAD. The declared local-fast
  entrypoint did not complete: its gate queue timed out after 3600s while
  another session's run held the shared gate; the finish-line run was waived by
  the nils-cli lead decision for this PR.

### Links

- <https://github.com/sympoies/nils-cli/issues/5443>
