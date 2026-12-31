## 2026-12-31 - Restore cancelled stop_reason for interrupted turns in archive reconcile and import (#5233)
<!-- devlog-id: 2026-12-31-issue-5233-archive-reconcile-interrupted-turns -->

### Result

- Claude and Codex transcript readers in nils-agent-memory now recognize
  provider interrupt records ([Request interrupted by user], [Request
  interrupted by user for tool use], and Codex turn_aborted) and restore
  stop_reason: cancelled.
- Turns interrupted before any agent text restore the same empty final row
  (text: "", stop_reason: cancelled, without incomplete) that live capture
  writes, while user prompts that merely quote the marker text remain normal
  human rows.
- Updated crates/agent-memory/docs/specs/conversation-archive-v1.md to document
  transcript interrupt handling and empty cancelled final rows.

### Why / context

- Archive reconcile and import previously ignored provider interrupt records,
  losing stop_reason: cancelled and omitting empty final rows for turns
  interrupted before any text.

### Evidence

- Pre-fix red recorded via test-first-evidence (cargo test -p nils-agent-memory
  --test transcript_import_interrupt: 0 passed, 3 failed); post-fix
  nils-agent-memory: 94 passed; local-fast gate passed (nils-agent-memory +
  nils-agent-session 5259 passed, 4 skipped).

### Links

- Issue: <https://github.com/sympoies/nils-cli/issues/5233>
