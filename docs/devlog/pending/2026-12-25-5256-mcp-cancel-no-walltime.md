## 2026-12-25 - MCP cancellation and write-deadline tests prove behavior, not wall time
<!-- devlog-id: 2026-12-25-5256-mcp-cancel-no-walltime -->

### Result

- The macos-agent MCP cancellation integration test no longer bounds the
  complete process run with wall time; it asserts the forwarded response
  instead: the fake upstream answers `cancelled:true` only after reading a
  forwarded notifications/cancelled frame.
- The fake waits up to 10 s for the cancellation frame and ignores other frames
  while waiting, far above any slow-host start or forwarding delay and far
  below the 120 s production response deadline, so `cancelled:false` can only
  mean the cancellation was never forwarded.
- Verified: a >1 s delayed fake start passes; a temporary drop of the forwarded
  cancellation fails the response assertion (false vs true); 20 consecutive
  passes on a busy Linux host; no retry, skip, or production-timeout changes.
- The macos-agent blocked-upstream-stdin integration test now proves the write
  deadline through behavior instead of a tight wall bound: exit code 70 first,
  then the terminal step `mcp_write_timeout`, before any time check. The fake
  sleeps 120 s without reading its stdin, and a host-independent 60 s bound
  (message prints the elapsed time) still catches a shutdown that waits for
  the fake to exit on its own.

### Why / context

- The 800 ms wall-time bound measured host process-start speed, not forwarding
  behavior; on a busy self-hosted macOS runner the complete run reached 1.275 s
  and 0.936 s, failing the test while forwarding worked correctly and knocking
  the dependent PR out of the merge queue.

### Evidence

- Tracking issue sympoies/nils-cli#5256 carries the CI failure records and the
  acceptance criteria; red, green, and negative-demo runner logs are retained
  in the session evidence directory (not committed).

### Links

- <https://github.com/sympoies/nils-cli/issues/5256>
