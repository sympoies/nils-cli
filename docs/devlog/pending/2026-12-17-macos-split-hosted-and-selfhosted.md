## 2026-12-17 - Split full-validation macOS jobs across hosted and self-hosted runners
<!-- devlog-id: 2026-12-17-macos-split-hosted-and-selfhosted -->

### Result

- Full-validation macOS test partition 2 runs on the NILS_MACOS_RUNNER pool and
  macos_clippy plus partition 1 on hosted macos-15; each retry wave moves a
  missed job to the other pool, and unset keeps every wave hosted

### Why / context

- Routing every macOS job to the single self-hosted seat made a merge-queue
  entry take about 110 minutes against about 45-55 on hosted runners, and one
  entry failed on the wait budget with no failing test (#4845)

### Evidence

- Contract tests cover the per-wave runs-on expressions and the wave-aware
  runner-label evidence in delivery-workflow.test.py and
  macos-runner-capacity.test.cjs

### Links

- Refs #4845
- Refs #4533
