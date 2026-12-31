## 2026-12-31 - Allow 20 executable capabilities per dispatch
<!-- devlog-id: 2026-12-31-agent-hook-dispatch-budget-5605 -->

### Result

- An agent-hook dispatch admits 20 executable capabilities and rejects 21
  before starting any handler.

### Why / context

- Adding one guard to a full 17-rule policy caused even harmless events to fail
  preflight. Keeping separate rules preserves independent failure handling.

### Evidence

- The boundary tests retained all 20 decisions and found no handler starts at
  21. All 20 handlers completed the slow-probe test without a timeout change.

### Links

- <https://github.com/sympoies/nils-cli/issues/5605>
