## 2026-12-30 - Read session context usage without refreshing the session
<!-- devlog-id: 2026-12-30-issue-4675-context-usage -->

### Result

- The context-usage command returns a managed ID and optional provider facts,
  and rejects binding changes during the read.

### Why / context

- Synchronous hooks need a bounded read. A missing provider identity leaves
  usage unavailable, even when inspection could recover it from history.

### Evidence

- Provider parity and replacement tests passed. Over 40 fresh Linux release
  processes per command on a running Claude fixture, median CPU fell from
  25.813 ms to 8.943 ms.

### Links

- <https://github.com/sympoies/nils-cli/issues/4675>
