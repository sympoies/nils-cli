## 2026-12-22 - Settle consumed prompt receipts under the session fence
<!-- devlog-id: 2026-12-22-4696-fenced-prompt-settlement -->

### Result

- The bearer-protected settle endpoint reconciles keyed receipts, can submit an
  exactly owned Claude composer with one recovery Enter, and records proven
  idle non-delivery. Native providers use read-only observations.
- Enter goes only to rows that read literally as the prompt. A wrapped draft
  whose rebuilt reading matches stays unknown with no key, because Claude's own
  breaks cannot be told apart from typed ones.

### Why / context

- A consumed key must survive daemon restart and ambiguous input without
  repeating its paste or dispatch.

### Evidence

- Synthetic HTTP fixtures cover lost Enter, restart, native dispatch counters,
  stale incarnation, changed whitespace, added and removed row breaks and
  foreign composer preservation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4696>
- <https://github.com/sympoies/nils-cli/issues/5220>
