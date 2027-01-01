## 2027-01-01 - Check Codex history before stopping a move source
<!-- devlog-id: 2027-01-01-issue-5690-codex-history-preflight -->

### Result

- Codex moves now classify the selected rollout during planning and check it
  again before exit. Both preparation paths require the classification. The
  exchanged field stays outside stored reservations and signed evidence.

### Why / context

- The previous check ran at export, after a source could already have exited.
  Codex 0.180.0 can rebuild page indexes from standalone JSONL, but a history
  base can require another rollout. Paginated admission remains closed while
  clean-home recovery is verified.

### Evidence

- Before the fix, the managed stop fixture accepted a history replacement that
  referenced a missing prefix. Signed export and stage independently refused a
  two-turn paginated rollout.

### Links

- <https://github.com/sympoies/nils-cli/issues/5690#issuecomment-8277472991>
