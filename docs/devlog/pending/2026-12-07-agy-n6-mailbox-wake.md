## 2026-12-07 - agy mailbox wake slice
<!-- devlog-id: 2026-12-07-agy-n6-mailbox-wake -->

### Result

- agy mailbox wakes ride the guarded bridge send: one body-free text wake per
  eligible generation to the exact idle recipient; busy defers and releases the
  claim, an unconfirmed write retains it
- the bridge allows once only the recipient's own trusted inbox read; every
  other permission request is still rejected and counted

### Why / context

- a restricted recipient cannot read its inbox unless the bridge grants that
  exact command, and a second writer would break the single-writer guarantee

### Evidence

- Tier A: five fake-provider wake tests failed by assertion on the stacked base
  and pass
- Live agy smoke left to the tester
