## 2026-12-30 - Guard restart and resume by session incarnation
<!-- devlog-id: 2026-12-30-guard-restart-and-resume-by-session-incarnation-18f5c676970a6c6e-31cdf5 -->

### Result

- Both lifecycle commands accept --expected-incarnation and report the actual
  launch ID on a conflict.

### Why / context

- A replacement can arrive between inspection and recovery. Comparing the
  caller’s ID under the record lock protects the replacement before exit, stop
  or launch.

### Evidence

- The resume_status CLI fixtures verified conflict details, unchanged session
  files and unchanged tmux calls for running, stopped and missing runtime
  identities.

### Links

- <https://github.com/sympoies/nils-cli/issues/4162>
