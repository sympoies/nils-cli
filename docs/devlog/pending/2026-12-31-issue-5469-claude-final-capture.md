## 2026-12-31 - Refuse keys when the final Claude capture shows a fork
<!-- devlog-id: 2026-12-31-issue-5469-claude-final-capture -->

### Result

- Guarded Enter and cleanup check the pane already read for response tracking.
  Direct submission and permission keys also check their last screen before
  sending input.

### Why / context

- A focused fork can keep the main conversation identity. Checking only the
  hook after reading the pane allowed Enter to submit a different draft.

### Evidence

- In the modeled terminal, a fork on post-paste capture 3 blocked Enter while
  capture 4 returned submitted. Both now preserve the fork draft without
  sending a key.

### Links

- <https://github.com/sympoies/nils-cli/pull/5581>
