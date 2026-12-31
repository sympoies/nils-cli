## 2026-12-30 - Queued notices wait for provider ingress at turn end
<!-- devlog-id: 2026-12-30-issue-5316-notice-ingress -->

### Result

- Queued notices retry a safe pending admission for up to five seconds with the
  original key.

### Why / context

- The idle guard could see a provider hook waiting for the record lock. The
  next attempt could meet the same hook even earlier in permission preflight,
  which omitted the retry details.

### Evidence

- Both guarded_send Claude provider_event cases failed before the fix and
  passed after it, covering one native submission and safe expiry with key
  reuse.

### Links

- <https://github.com/sympoies/nils-cli/issues/5316>
