## 2026-12-28 - Prove wrapped Codex prompts on idle terminal sends
<!-- devlog-id: 2026-12-28-issue-5421-codex-idle-wrap -->

### Result

- Codex terminal sends with `--require-idle` and one Enter check for an empty
  composer before pasting. Matching rules around the input allow the existing
  wrapped cursor proof without opting into stale draft removal or native
  dispatch.

### Why / context

- On the same synthetic Codex CLI 0.180.0 capture, both 1.47.17 and 1.47.18
  refused after paste with the idle guard alone. Adding the empty-composer
  guard let both releases submit once. The single-row refusal masked a skipped
  ownership check.

### Evidence

- The 110-character regression failed before the change. Modeled 80- and
  200-column sends now submit once, and pre-existing drafts, edited rows and
  uncertain layouts receive no keys. Both structured prompt endpoints already
  delivered through the native channel.

### Links

- Refs #5421
