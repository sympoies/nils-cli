## 2026-12-19 - Fail a gate build fast when it stays throttled over memory.high
<!-- devlog-id: 2026-12-19-issue-4864-gate-throttle-fail-fast -->

### Result

- A Linux gate workload kept over memory.high and stalling on memory for
  NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS is stopped with exit code 124 and a
  message naming the cap, the measured stall fraction, and its overrides,
  instead of being throttled indefinitely while holding the gate; a build
  progressing over the cap completes and keeps its own exit status.

### Why / context

- The kernel throttles a cgroup over memory.high instead of failing it; a build
  that cannot fit held its gate slot for hours on a smaller host and blocked
  other sessions.

### Evidence

- Fake cgroup files with an advancing high counter reproduce the
  sustained-throttle stop with the documented exit code and message; an
  under-limit build and brief spikes complete unaffected; the full gate test
  cluster passes.
- Review repair round: real-cgroup probes showed the high counter rising for a
  progressing cache-bound build over a 2GiB cap that completed in under a
  minute, so the stop now also requires a full memory stall fraction of at
  least 20% over the sustained window; probes measured at most ~5% for
  progressing passes and ~50% or more for a thrashing reference, and an
  unreadable memory.pressure file leaves the counter streak in charge. A
  progressing build over the cap completes; a stalled one stops with exit 124
  naming the stall fraction. Any abnormal worker exit stops the workload
  group, a dead supervisor stops it with exit 125, and
  NILS_CLI_GATE_MEMORY_THROTTLE_SECONDS is validated before queueing.
- Review round 2: the stall fraction now measures the trailing throttle
  window instead of the whole streak, so a late thrash is not diluted by a
  long progressing phase; an unreadable memory.pressure file leaves the
  monitor passive rather than trusting the counter alone; the monitor's poll
  sleep is a replaceable seam so the interrupt test no longer patches the
  time module that subprocess wait polling shares; the runbook documents
  exit 125.

### Links

- <https://github.com/sympoies/nils-cli/issues/4864>
