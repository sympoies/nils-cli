## 2027-01-01 - Keep notice attribution consistent across history and prompt reads
<!-- devlog-id: 2027-01-01-notice-attribution-recovery -->

### Result

- Use the same receipt decision for history, list previews and prompt tails.
  Keep unresolved headers provisional with stable IDs and retry delayed
  terminal pairs.

### Why / context

- Independent preview filters could consume a clear receipt twice, expose a
  launch during a ledger error or discard a typed mailbox envelope.

### Evidence

- Reproduced nine review findings with synthetic histories, including a stopped
  resume, a 70 KiB archived association gap and a terminal ledger over 1 MiB.

### Links

- <https://github.com/sympoies/nils-cli/issues/4803>
