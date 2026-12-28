## 2026-12-28 - agent-session: isolation timeouts for refresh and queued clear
<!-- devlog-id: 2026-12-28-isolation-refresh-timeouts -->

### Result

- Queued-clear probe waits now each get their own 4s budget instead of sharing
  one deadline across probes, so a slow first probe cannot starve the second.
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
  probes within 0.17s when unloaded, so the failures were scheduling stalls,
  not handler latency.

### Links

- <https://github.com/sympoies/nils-cli/issues/5367>
