## 2026-12-25 - Report gone wake recipients as unavailable
<!-- devlog-id: 2026-12-25-issue-5178-wake-status-404-error-code -->

### Result

- A remote wake lookup whose relay answers 404 message-not-found now reports
  wake-status-unavailable instead of wake-status-unsupported. Only a missing
  relay route (route-not-found, unreadable or oversized body) stays
  unsupported.

### Why / context

- The relay distinguishes a gone recipient session from an unknown coordination
  route, but the sender mapped every 404 to unsupported and reported the wrong
  reason.

### Evidence

- Fixture-only loopback relay tests cover each 404 body class and unchanged
  non-404 outcomes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5178>
