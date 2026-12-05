## 2026-12-05 - Compare standard hook runner outcomes
<!-- devlog-id: 2026-12-05-compare-standard-hook-runner-outcomes-18ee1a076086d160-16ed3 -->

### Result

- Added a synthetic standard-chain comparison for standalone and shared runner
  dispatch.

### Why / context

- The optional shared runner needs evidence across normal decisions, handler
  failures, and coordination modes before default enablement.

### Evidence

- Release-build synthetic comparison and existing python_runner integration
  tests passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4472>
