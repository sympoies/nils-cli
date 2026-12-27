## 2026-12-27 - Identify agy configuration refusals across launch checks
<!-- devlog-id: 2026-12-27-agy-admission-reasons -->

### Result

- Both launch checks report a stable reason under
  agy-autonomous-config-unverified without changing admission rules.

### Why / context

- The held bridge must let the caller reconstruct the same remedy without
  copying settings, parser errors or provider messages.

### Evidence

- Eight regression cases reproduced missing reasons and passed after the
  diagnostic change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5083>
