## 2026-12-27 - Pane sample test no longer depends on host speed
<!-- devlog-id: 2026-12-27-issue-4962-pane-sample-test -->

### Result

- The agent-session pane sample test sets the clock and the capture result
  itself. Production sampling keeps its 250 ms capture budget and 300 s sample
  lifetime.

### Why / context

- The test failed when its first fake capture took longer than 250 ms: a
  timed-out capture is correctly not cached, so the second sample captured
  again. A second boundary was suspected but cannot expire a sample.

### Evidence

- A first capture held past the budget reproduced the reported 2-instead-of-1
  assertion. After the change the test passed 20 of 20 runs on macOS with
  retries off.

### Links

- <https://github.com/sympoies/nils-cli/issues/4962>
