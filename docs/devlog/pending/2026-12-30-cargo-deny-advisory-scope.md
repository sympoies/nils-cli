## 2026-12-30 - Scope advisory blocking to dependency changes and releases
<!-- devlog-id: 2026-12-30-cargo-deny-advisory-scope -->

### Result

- CI warns on advisories for verified unrelated changes. A six-hour main audit
  tracks fixes, and releases run a fresh blocking audit even after validation
  reuse.

### Why / context

- A new RustSec entry could stall unrelated merges. Warning only on a complete
  advisory result preserves duplicate bans and keeps tool failures blocking.

### Evidence

- The source-only fixture failed before the change. A live read-only audit
  confirmed warning and blocking exits for the same finding, and offline
  fixtures covered issue deduplication and deadlines.

### Links

- Refs #5537

### Follow-ups

- On 2027-02-10 compare merge-stop frequency and duration with the issue
  baseline.
