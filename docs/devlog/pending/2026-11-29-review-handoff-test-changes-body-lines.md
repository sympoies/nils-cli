## 2026-11-29 - forge-cli test-changes errors quote the rejected PR-body lines
<!-- devlog-id: 2026-11-29-review-handoff-test-changes-body-lines -->

### Result

- A rejected ## Test changes declaration now lists the offending lines of the
  PR body read from the provider during that call; previously the error detail
  printed the expected declaration, which looked like a stale body.

### Why / context

- The validator and the emitter share one comparison and the validator reads
  the live body on every call; only the error text was misleading (#4256).

### Evidence

- TODO
