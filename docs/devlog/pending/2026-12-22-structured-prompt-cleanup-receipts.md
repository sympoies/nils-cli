## 2026-12-22 - Verify empty restoration before recording a Claude refusal
<!-- devlog-id: 2026-12-22-structured-prompt-cleanup-receipts -->

### Result

- Structured prompts retain observed residue and require verified empty
  restoration before a zero-Enter post-paste refusal. The receipt writer
  rejects inconsistent refusals.

### Why / context

- A not-sent flag could conceal failed cleanup. A direct stuck send also
  reported unreadable input when its exact paste was still visible.

### Evidence

- Synthetic tests reproduced the retained text, contradictory classification
  and invalid publication. The matrix crosses Enter history, cleanup flags and
  four residue classes through claim and lookup.
- Two idle-boundary tests failed when the modeled tmux started slowly, because
  a time budget ran out before the step under test. They now use the test-only
  budget. The uncertain-paste test also checks that the paste ran exactly once.

### Links

- Refs #4678
