## 2026-12-29 - Recover retired review coordinators on oversized boards
<!-- devlog-id: 2026-12-29-issue-5476-retired-review-coordinator-board-cap -->

### Result

- Retirement proof uses complete machine views when the ordinary board hits the
  1024-record cap, then checks the complete live view. Recovery repeats the
  proof before the ledger append.

### Why / context

- Unrelated closed rows could block an eligible supervisor while the existing
  machine queries could still supply complete lifecycle evidence.

### Evidence

- All nine capped-board integration tests failed before the fix and passed
  afterward. Fixtures cover retained evidence, absence, query refusals and a
  coordinator becoming live before append.

### Links

- <https://github.com/sympoies/nils-cli/issues/5476>
