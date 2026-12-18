## 2026-12-18 - Expose review-handoff publisher provenance
<!-- devlog-id: 2026-12-18-issue-4908-review-handoff-publisher -->

### Result

- GitHub review-handoff inspection JSON includes versioned publisher evidence
  for retained ledger records.

### Why / context

- GitHub exposes immutable comment actor and App IDs but no historical
  installation ID. Repository policy verifies the available identity and
  preserves existing handoff admission by default.

### Evidence

- Synthetic handoff fixtures reproduced missing publisher evidence and
  acceptance of unverified publishers on the baseline. Focused integration
  tests verified the publisher contract.

### Links

- <https://github.com/sympoies/nils-cli/issues/4908>
