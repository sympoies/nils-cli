## 2026-12-03 - Reduce review handoff inspection latency
<!-- devlog-id: 2026-12-03-reduce-review-handoff-inspection-latency-18edb282794a9318-11b54 -->

### Result

- Read review candidates with bounded concurrency during inspection while
  preserving ordered decisions.

### Why / context

- Long reply histories previously required sequential provider reads for every
  candidate.

### Evidence

- Synthetic provider fixture compares output, requests, latency, and
  speculative errors.

### Links

- <https://github.com/sympoies/nils-cli/issues/4352>
