## 2026-12-31 - Refuse ambiguous agy provider replacement
<!-- devlog-id: 2026-12-31-agy-reload-survivors -->

### Result

- The bridge checks runtime membership twice against the identities recorded
  before provider launch. A reload timeout blocks automatic replacement.

### Why / context

- An ACP front can start a worker after tree capture. A cancelled reader can
  consume a partial tool update before EOF reaches the outer reader.

### Evidence

- At 8c76090d both synthetic regressions produced two prompts. All 17 focused
  provider exit tests passed after repair with retries disabled.

### Links

- <https://github.com/sympoies/nils-cli/pull/5600>
