## 2026-12-31 - Serialize local Codex login updates
<!-- devlog-id: 2026-12-31-codex-local-writers-4636 -->

### Result

- Local credential writers take ordered locks before committing changes.
  Refresh holds the guards through the exchange, reread, timestamp and
  dependent sync.

### Why / context

- A stored refresh merged an old snapshot over a rotation copied by sync. A
  lost response can also leave the same consumed token in several profiles.

### Evidence

- The synthetic refresh versus sync test failed on e927de4a0. All ten writer
  tests passed after coordination, including contention, stale inputs and lost
  responses.

### Links

- <https://github.com/sympoies/nils-cli/issues/4636>
