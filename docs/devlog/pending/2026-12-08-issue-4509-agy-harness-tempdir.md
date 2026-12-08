## 2026-12-08 - agy test harness stops provider processes before tempdir removal
<!-- devlog-id: 2026-12-08-issue-4509-agy-harness-tempdir -->

### Result

- The agy turn-test harness now records every launched session and, in Drop,
  stops each one with a guarded pane process-group SIGKILL, kill-session, and a
  bounded wait on the zombie-aware verify_stopped check, so no provider-side
  writer is alive when the scoped tempdir is removed. The agy send admission
  deadline keeps the production hold budget while the test budget shortens only
  the provider-evidence wait. Two regression tests cover the leak (a
  HUP-resistant burst writer) and the budget determinism (a slow has-session
  guard observation).

### Why / context

- A provider-side writer that outlives the test body recreates entries in the
  harness root while remove_dir_all runs, failing the scoped tempdir drop with
  ENOTEMPTY; a fixed 900 ms test budget could be consumed by a slow
  hosted-runner tmux probe, turning the intended send-native-unconfirmed
  outcome into send-guard-observation-timeout and blocking the v1.46.14 release
  gate.

### Evidence

- tempdir-leak-probe runs of the agy suite; 15/15 red and 15/15 green loops of
  the leak regression test with the harness shutdown toggled; full agy suite
  32/32; cargo nextest red recorded before the fix

### Links

- <https://github.com/sympoies/nils-cli/issues/4509>
