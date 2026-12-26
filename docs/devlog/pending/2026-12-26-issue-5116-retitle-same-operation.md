## 2026-12-26 - Replay a retitle that a concurrent evaluation already ended
<!-- devlog-id: 2026-12-26-issue-5116-retitle-same-operation -->

### Result

- A manual retitle sent while serve runs its startup recovery pass now returns
  the recorded result, success or failure, instead of retitle-v3-state-conflict
  or retitle-v3-memory-not-ready. The title is still committed once.

### Why / context

- The recovery pass adopts pending operations of every session, so it can see
  the receipt a new manual request has just written and evaluate the same
  operation. Both read the session without its lock. The first commit changed
  the revisions, and the second one mistook that for a foreign change.
- The conflict stays for a change by another operation, another session
  incarnation and a receipt that has not ended.

### Evidence

- With a temporary delay that widens the window, the two affected integration
  tests failed 59 of 60 and 60 of 60 runs before the change and 0 of 60 after
  it. The committed regression tests order the two evaluations explicitly and
  use no sleep.

### Links

- <https://github.com/sympoies/nils-cli/issues/5116>
