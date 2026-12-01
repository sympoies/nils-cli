## 2026-12-01 - Stabilize guarded send timing fixtures
<!-- devlog-id: 2026-12-01-guarded-send-timing-fixtures-4225 -->

### Result

- Guarded paste and mailbox wake fixtures advance on observable capture events
  instead of elapsed time.

### Why / context

- Synthetic rendering and capture delays could consume the observation budget
  on loaded hosts.

### Evidence

- Reproduced the four timing failures with injected fixture delays and verified
  the event-driven cases.

### Links

- <https://github.com/sympoies/nils-cli/issues/4225>
