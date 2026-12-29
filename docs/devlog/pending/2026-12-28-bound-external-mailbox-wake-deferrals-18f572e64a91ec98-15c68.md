## 2026-12-28 - Bound external mailbox wake deferrals
<!-- devlog-id: 2026-12-28-bound-external-mailbox-wake-deferrals-18f572e64a91ec98-15c68 -->

### Result

- Local operators can hold wakes for an exact runtime and release each holder
  independently.

### Why / context

- Incoming mail can otherwise restart work while an operation waits for idle.

### Evidence

- The message reminder integration test exercises overlapping holds and one
  coalesced delivery.

### Links

- <https://github.com/sympoies/nils-cli/issues/4438>
