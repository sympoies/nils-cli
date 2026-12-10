## 2026-12-10 - Require object-shaped restricted agy settings
<!-- devlog-id: 2026-12-10-agy-restricted-settings-and-gate-coverage -->

### Result

- Require JSON objects for restricted agy settings and permissions, and cover
  inherited configuration and launch lifecycle gates.

### Why / context

- The derived structs also accepted arrays. Streaming object entries preserves
  duplicate-field rejection and keeps the presentation allowlist empty pending
  the provider settings inventory.

### Evidence

- Both object-shape assertions reproduced the old array acceptance in the
  targeted nextest run.

### Links

- <https://github.com/sympoies/nils-cli/issues/4434>
