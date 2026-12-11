## 2026-12-11 - Review-handoff recover without a board row or a fresh base (#4615)
<!-- devlog-id: 2026-12-11-review-handoff-recover-4615 -->

### Result

- recover accepts a provider base behind the cached default branch when the PR
  head merges cleanly onto the cached tip
- recover --board-row-aged-out with --coordinator-session records an audited
  supervisor attestation when the board has no row; the refusal now names the
  recorded coordinator digest

### Why / context

- recover refused a PR whose provider base trailed a busy default branch, and
  could not retire a coordinator whose session-board row aged out

### Evidence

- TODO
