## 2026-12-19 - Fail a gate build fast when it stays throttled over memory.high
<!-- devlog-id: 2026-12-19-issue-4864-gate-throttle-fail-fast -->

### Result

- A Linux gate workload kept over memory.high for
  NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS is stopped with exit code 124 and a
  message naming the cap and its override, instead of being throttled
  indefinitely while holding the gate.

### Why / context

- The kernel throttles a cgroup over memory.high instead of failing it; a build
  that cannot fit held its gate slot for hours on a smaller host and blocked
  other sessions.

### Evidence

- Fake cgroup files with an advancing high counter reproduce the
  sustained-throttle stop with the documented exit code and message; an
  under-limit build and brief spikes complete unaffected; the full gate test
  cluster passes.

### Links

- <https://github.com/sympoies/nils-cli/issues/4864>
