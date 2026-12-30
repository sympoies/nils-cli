## 2026-12-30 - Scope advisory blocking to dependency changes and releases
<!-- devlog-id: 2026-12-30-cargo-deny-advisory-scope -->

### Result

- CI warns on advisories for verified unrelated changes. A six-hour main audit
  tracks fixes. Releases require a fresh full audit before builds and on every
  GitHub Release upload, crates.io publication and Homebrew dispatch attempt.

### Why / context

- A new RustSec entry could stall unrelated merges. Warning only on a complete
  advisory result in CI preserves duplicate bans and keeps tool failures blocking.
- A publisher retry can reuse an earlier gate after an exception expires.
  A version may be on GitHub Releases but missing from crates.io or Homebrew.
  Fix policy violations on `main` and cut a new tag. If only the audit tool or
  network failed, rerun the affected job after recovery.

### Evidence

- The source-only fixture failed before the change. A live read-only audit
  confirmed warning and blocking exits for the same finding, and offline
  fixtures covered issue deduplication and deadlines.
- All three publishers reached a simulated write on a clean audit. Retry
  fixtures exposed writes after a new advisory, exception expiry or unreadable
  output before the fix. Each case now stops before the write.

### Links

- Refs #5537

### Follow-ups

- On 2027-02-10 compare merge-stop frequency and duration with the issue
  baseline.
