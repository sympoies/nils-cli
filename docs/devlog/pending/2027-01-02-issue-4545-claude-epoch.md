## 2027-01-02 - Claude recovery keeps a revoked runtime quarantined across an unproven epoch change
<!-- devlog-id: 2027-01-02-issue-4545-claude-epoch -->

### Result

- A verified publication present before OAuth revocation left same-account
  recovery blocked at the 120-second deadline. The scheduled recheck still
  refused it at 600 seconds.

### Why / context

- The publication receipt confirms the local snapshot and store checks. It
  carries no evidence that one authority epoch follows another, so a higher
  generation in a different epoch cannot authorize a restart.

### Evidence

- A synthetic broker and clock reproduced publication_deadline and
  credentials_not_republished with zero provider probes. This establishes the
  behavior of the current controller. The original incident had no retained
  receipt.

### Links

- <https://github.com/sympoies/nils-cli/issues/4545#issuecomment-8294003522>
