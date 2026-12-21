## 2026-12-22 - Verify agy mailbox turns through provider work
<!-- devlog-id: 2026-12-22-verify-agy-mailbox-turns-through-provider-work-18f35fa787d3e8ed-1f42ab -->

### Result

- Guarded wakes give the author both inbox and body read commands. An empty
  completion retains its claim and reports agy-no-provider-work. Same-machine
  senders can inspect wake status separately from delivery.

### Why / context

- A terminal response proves turn completion but cannot establish that the
  recipient acted on the prompt. Retrying a possible write would risk duplicate
  turns.

### Evidence

- The two-daemon agy mailbox fixture verified a revision-checked challenge
  reply and an empty turn that retained its generation.

### Links

- <https://github.com/sympoies/nils-cli/issues/5044>
