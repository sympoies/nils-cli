## 2026-12-27 - Explain drafts blocking guarded mailbox wakes
<!-- devlog-id: 2026-12-27-guarded-wake-draft-audit -->

### Result

- Message audit identifies a confirmed draft and tells the recipient to send or
  clear it after the delay threshold.

### Why / context

- The dispatcher only recognized the guarded composer refusal on the
  replacement startup path. An ordinary idle session instead reported the
  unavailable provider route.

### Evidence

- The dispatch regression reproduced provider-not-ready on a queued wake before
  the change. The audit now separates the draft reason from the route detail.

### Links

- <https://github.com/sympoies/nils-cli/issues/5179>
