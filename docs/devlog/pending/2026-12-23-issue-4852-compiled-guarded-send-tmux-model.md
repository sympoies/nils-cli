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
  delay. With 1.05 seconds, the 20 affected guarded_send tests all failed
  before this change and all pass after it.
- A randomized comparison of the old and new models found no difference in
  output, exit status or state files over 38,423 tmux commands.
- Side by side at 8 threads each on a loaded Linux host, the 283 tests took 105
  instead of 154 seconds; the median test went from 1.96 to 1.07 seconds and
  p90 from 10.47 to 5.30. One wrapped send starts about 51 programs instead of
  163.
- These are Linux results. The macOS merge checks have to confirm the effect
  there.

### Links

- <https://github.com/sympoies/nils-cli/issues/4852>
- <https://github.com/sympoies/nils-cli/issues/4853>
