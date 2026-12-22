## 2026-12-23 - Answer the guarded-send tmux model from the test executable
<!-- devlog-id: 2026-12-23-issue-4852-compiled-guarded-send-tmux-model -->

### Result

- The guarded_send, claude_notice and send_guard transaction fixtures no longer
  start Python. A fixture links tmux to the running test executable; a process
  started through that link answers one tmux command from the state files
  beside it and exits before libtest starts. The Python model and its shell
  fast path are removed. Production timeouts, retry counts and test assertions
  are unchanged.

### Why / context

- On a loaded host the interpreter start of the modeled tmux used up the
  production one-second command bound and the 15-second send budget, so sends
  failed before they reached the behavior under test. Delaying only those
  Python starts reproduced the macOS merge-queue failures on Linux. A link to
  the test executable adds no new executable file per fixture. Tests must not
  write through that link: Fixture::wrap_tmux puts a script in front of the
  model instead.

### Evidence

- With 0.35, 0.7 and 1.05 seconds added to each Python start, 40, 45 and 56 of
  the 59 affected agent-session tests failed on Linux; 58 passed without the
  delay. A randomized comparison of the old and new models over about 21,000
  tmux commands covered output, exit status and state files.

### Links

- <https://github.com/sympoies/nils-cli/issues/4852>
- <https://github.com/sympoies/nils-cli/issues/4853>
