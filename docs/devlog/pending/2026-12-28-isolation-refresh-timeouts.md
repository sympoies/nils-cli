## 2026-12-28 - agent-session: isolation timeouts for refresh and queued clear
<!-- devlog-id: 2026-12-28-isolation-refresh-timeouts -->

### Result

- Each queued-clear probe wait now has its own 4s limit, and the fixture's
  single `wait_idle` window is 15s instead of 5s. The window still covers all
  probes together: at most two waits (8s) plus 7s for the relaunch and the
  final admission. A slow first probe within its limit no longer starves the
  second.
- The 65-refresh retention test now waits up to the production refresh receipt
  deadline (9s) for each credential response and control retirement, instead of
  3s.

### Why / context

- Both tests flaked only under host load in the isolated --local-fast run;
  assertions and the refusal contract are unchanged.

### Evidence

- Prescribed isolation stress run (NEXTEST_TEST_THREADS=1, retries=0,
  stress-count=5) passes 5/5 for both tests.
- Local instrumentation showed refresh responses at or below 0.21s and busy
  probes within 0.17s when unloaded, which suggests scheduling stalls rather
  than handler latency. The cause of the recorded stalls was not measured.
- Fault injection (3s delay after the first probe, record lock held 2.5s after
  the relaunch): `wait_idle` 5 fails with `missing busy probe`, 15 passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5367>
