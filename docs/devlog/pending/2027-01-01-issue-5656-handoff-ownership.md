## 2027-01-01 - Read review handoff ownership without evaluating approval
<!-- devlog-id: 2027-01-01-issue-5656-handoff-ownership -->

### Result

- The inspect command accepts --ownership-only and reports both owner digests,
  the assigned head and the current head with approval_evaluated set to false.

### Why / context

- An ownership scan needs the complete trusted ledger even when the configured
  reviewer differs. Rebuilding approval evidence adds provider requests to
  every active assignment.

### Evidence

- The approved fixture recorded three calls for ownership and eight for default
  inspection. Focused tests also rejected unreadable, incomplete and untrusted
  ledgers.

### Links

- <https://github.com/sympoies/nils-cli/issues/5656>
