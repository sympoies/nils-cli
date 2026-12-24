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

- With 1.05 seconds added to each Python start and retries disabled, on macOS,
  148 of the 263 tests in the affected modules fail on main and 4 with this
  change. Of the 162 tests that used a replaced model, 145 fail on main and
  none with this change.
- A randomized comparison of the old and new models found no difference in
  output, exit status, state files or file permissions over 4,000 commands.
- Six faults, put into the terminal model one at a time, each make at least one
  test fail. So does a product change that lets cleanup delete the owner's text.
- None of the 12 tests in #5184 used these models, so this change does not fix
  them. With 1.05 seconds added to each start of their shell scripts, three of
  them fail with the error from CI, with and without this change.
- Two collapsed-paste tests can still fail on a heavily loaded host. The cause
  is not proven.

### Links

- Refs #4852
- Refs #5184
