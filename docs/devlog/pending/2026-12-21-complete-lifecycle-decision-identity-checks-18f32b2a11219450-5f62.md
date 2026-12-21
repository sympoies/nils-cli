## 2026-12-21 - Complete lifecycle decision identity checks
<!-- devlog-id: 2026-12-21-complete-lifecycle-decision-identity-checks-18f32b2a11219450-5f62 -->

### Result

- The shared evaluator rejects incomplete reviewer and successor identities and
  reports opaque actual and required values for action-binding mismatches.

### Why / context

- Session and forge adapters need a shared denial and diagnostic contract
  before activation. They supply policy and authoritative facts and enforce
  conditional writes.

### Evidence

- The synthetic lifecycle integration suite reproduced four behavioral failures
  on the baseline and passed all 15 cases after the evaluator change.

### Links

- <https://github.com/sympoies/nils-cli/pull/5017>
