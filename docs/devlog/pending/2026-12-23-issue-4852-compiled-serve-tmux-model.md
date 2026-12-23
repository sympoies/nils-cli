## 2026-12-23 - Answer the serve tmux models from the test executable
<!-- devlog-id: 2026-12-23-issue-4852-compiled-serve-tmux-model -->

### Result

- The structured-prompt and mailbox-wake tests of the server no longer start a
  Python tmux model. A fixture links tmux to the running test executable; a
  process started through that link answers one tmux command from the state
  files beside it. The two Python models and the text edits that tests made to
  them are removed. Each edit is now a marker file.
- The idle-boundary and native-reconciliation tests that do not measure time
  install the test-only budget from #5049. Two native tests also end the
  confirmation after the provider's acknowledgement instead of waiting it out.
- No assertion and no production time limit changes.

### Why / context

- These tests start many modeled tmux commands per send. When the starts are
  slow, a send budget or the one-second readiness budget runs out before the
  behavior under test.
- The faster model exposed a race in the readiness helper: a list read starts
  no observation while the previous one is still finishing, so the helper could
  wait for a result that never came. It now waits for the previous one first.
- Eight switches of the old wake model had no user left and are not carried
  over.

### Evidence

- With 1.05 seconds added to each Python start and retries disabled, 118 of the
  191 tests failed before this change. All 190 pass after it.
- A randomized comparison of the old and new models found no difference in
  output, exit status, state files or file permissions over 18,782 commands.
- With 250 ms added to each start of the new model, 34 of the 35 idle-boundary
  and native-reconciliation tests pass. The other one,
  `idle_boundary_list_does_not_wait_on_a_slow_provider`, limits a list read to
  one second on purpose, so its limit stays.
- Tests that keep the production cleanup limits can still exceed them on a
  heavily loaded host. At a load of about 60 on 32 threads, two collapsed-paste
  tests each did so once with the new model, and one of them once with the old.
- Side by side at 6 threads each, the median test went from 2.5 to 1.8 seconds
  and the suite from 142 to 112 seconds.

### Links

- Refs #4852
