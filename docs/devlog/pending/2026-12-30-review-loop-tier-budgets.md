## 2026-12-30 - Enforce tier limits and approval authority on enrolled reviews
<!-- devlog-id: 2026-12-30-review-loop-tier-budgets -->

### Result

- The first review can bind tier limits to the ledger. Extension and risk
  acceptance check current approvers, and open blockers require structured
  evidence.
- Enrolled receipts bind a grant to its policy commit. Both admission routes
  recheck prior approvals after rollback. Independent approver sessions can
  record a disposition without acquiring the review assignment.

### Why / context

- A shared provider login cannot establish an attested role. Existing reviews
  and their recorded digests must survive activation and rollback.

### Evidence

- Focused review-loop provider tests reproduced the five-round medium budget
  and verified the one-round limit. Delivery serialization tests preserve
  existing row bytes.
- Review regressions cover shared logins, executable selection, receipt
  replay, signed replacements, generated output and separate writers.

### Links

- <https://github.com/sympoies/nils-cli/issues/5250>
