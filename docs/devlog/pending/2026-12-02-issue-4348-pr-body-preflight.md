## 2026-12-02 - Preflight PR body declarations with shared parsers
<!-- devlog-id: 2026-12-02-issue-4348-pr-body-preflight -->

### Result

- PR creation, delivery and body edits validate test-change and provenance
  declarations before provider mutation.

### Why / context

- Shared review parsers prevent authors and reviewers from applying different
  section grammars; provider comparison remains a separate review gate.

### Evidence

- Synthetic author and review-handoff fixtures verify malformed and corrected
  sections at the same comparison.

### Links

- <https://github.com/sympoies/nils-cli/issues/4348>
