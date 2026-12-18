## 2026-12-18 - Share deterministic lifecycle decisions across CLI adapters
<!-- devlog-id: 2026-12-18-share-deterministic-lifecycle-decisions-across-cli-adapters-18f23fdc9b110c70-f5b6 -->

### Result

- Added a pure decision function to nils-common with scoped evidence, replay
  checks and step receipts.

### Why / context

- Session and forge callers need consistent eligibility when evidence changes
  or write confirmation is missing.

### Evidence

- Six synthetic lifecycle integration tests cover decision stability,
  eligibility, assignment identity and receipt replay.

### Links

- <https://github.com/sympoies/nils-cli/issues/4881>
