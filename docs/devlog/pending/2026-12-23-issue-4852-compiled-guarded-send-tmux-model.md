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

- Slow interpreter starts of the modeled tmux can use up the production
  one-second command bound and the 15-second send budget, so sends fail before
  they reach the behavior under test. This is shown only with a delay added to
  those starts. It is not proven that slow starts caused the macOS merge-queue
  failures: CPU load alone did not make the old tests fail on a Mac. A link to
  the test executable adds no new executable file per fixture. Tests must not
  write through that link: Fixture::wrap_tmux puts a script in front of the
  model instead.
- The model must survive a kill. A wrapped send uses up its 500 ms retry window
  after the paste and then kills a pane read that is still running, about once
  in 110 sends here. When a kill fell between truncating and writing a counter
  file, every later read failed. The Python model had the same weakness. State
  files are now replaced by a rename.

### Evidence

- With 0.35, 0.7 and 1.05 seconds added to each Python start, 40, 45 and 56 of
  the 59 affected agent-session tests failed on Linux; 58 passed without the
  delay. With 1.05 seconds, the 20 affected guarded_send tests all failed
  before this change and all pass after it.
- Before the rename fix, killing 2,494 pane reads at random moments broke the
  next read 83 times; after it, 1,560 kills broke none.
- With retries disabled on a loaded Linux host, 28 of 28 runs of the 22
  affected tests passed, and 408 of 408 runs of the row-boundary test.
- A randomized comparison of the old and new models found no difference in
  output, exit status or state files over 38,423 tmux commands.
- Side by side at 8 threads each, the 283 tests took 108 instead of 160
  seconds; the median test went from 2.18 to 1.11 seconds and p90 from 9.67 to
  5.48. One wrapped send starts about 51 programs instead of 163.
- On a 30-core Mac with 60 busy processes, the 273 guarded_send tests passed in
  3 of 3 runs both before and after this change. With 0.7 seconds added to each
  Python start, 57 failed before and none after.
- Whether the macOS merge checks fail less often is still open; it has to be
  measured there after the merge.

### Links

- <https://github.com/sympoies/nils-cli/issues/4852>
- <https://github.com/sympoies/nils-cli/issues/4853>
