## 2026-11-29 - Compact finished coordination receipts and shorten registry lock holds
<!-- devlog-id: 2026-11-29-compact-finished-coordination-receipts-and-shorten-registry-lock-holds-18ec6f31d432d0c7-1ab10f -->

### Result

- Full registry maintenance now compacts finished idempotency receipts after
  their message has been terminal for five minutes, leave a compact digest
  fence so late retries replay a thin outcome, count them in
  `receipt_evictions` and report them in `message audit`
  (`receipt_usage.compaction`).
- Serve's one-second notification discovery polls read an atomic registry
  snapshot and take `registry.lock` only when they must write; registry writers
  remove orphaned `.registry.json.tmp-*` files older than ten minutes.

### Why / context

- A busy host's registry grew to about 10 MB of mostly finished receipts, and
  every poll and write parsed it under the exclusive lock, so short-timeout CLI
  callers failed with `coordination-lock-timeout`.

### Evidence

- Synthetic busy-host fixture (11.2 MB registry, serve poll and write loop,
  concurrent lock probe; unoptimized test profile): registry 11.2 MB to 4.0 MB,
  lock busy for 93% of probes to 5%, probe wait p95 929 ms to 0.3 ms, steady
  serve write p95 951 ms to about 380 ms.

### Links

- <https://github.com/sympoies/nils-cli/issues/4242>
