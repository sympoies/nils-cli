## 2026-12-31 - Gate queued Codex replies on pending attention
<!-- devlog-id: 2026-12-31-issue-4474-codex-attention -->

### Result

- Prompt v2 callers can set require_unblocked to refuse delivery during an
  approval or question while admitting replies during ordinary work.

### Why / context

- A session listing can become stale before the daemon submits a reply.

### Evidence

- The native busy reply test verifies refused receipts, replay and a fresh
  retry during the same turn.

### Links

- <https://github.com/sympoies/nils-cli/issues/4474>
