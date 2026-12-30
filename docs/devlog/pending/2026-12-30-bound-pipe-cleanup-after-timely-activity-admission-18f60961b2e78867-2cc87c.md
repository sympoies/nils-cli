## 2026-12-30 - Bound pipe cleanup after timely activity admission
<!-- devlog-id: 2026-12-30-bound-pipe-cleanup-after-timely-activity-admission-18f60961b2e78867-2cc87c -->

### Result

- On Linux, a timely authenticated display request now gives all pipe workers
  one shared 50 ms cleanup window after helper exit or a forced display stop.

### Why / context

- The event deadline can already have passed when the dispatcher receives a
  queued request. An inherited stdout descriptor could turn a recorded event
  into a timeout while the reader waited for EOF.

### Evidence

- The queued stdout regressions failed before the fix and passed afterwards.
  All 11 display tests passed, including the held-open pipe, late request and
  rejection controls.

### Links

- <https://github.com/sympoies/nils-cli/pull/5575>
