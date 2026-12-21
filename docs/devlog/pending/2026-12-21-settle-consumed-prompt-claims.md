## 2026-12-21 - Settle consumed conversation prompt claims
<!-- devlog-id: 2026-12-21-settle-consumed-prompt-claims -->

### Result

- Add incarnation-fenced settlement with whole-turn Claude transcript proof,
  one durable recovery Enter and idle non-delivery.

### Why / context

- A lost acknowledgement can strand Claude input or leave callers unable to
  distinguish delivery from non-delivery.

### Evidence

- Fixture coverage exercises lost Enter, foreign drafts, restart, native
  provider reconciliation and the next mailbox generation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4696>
