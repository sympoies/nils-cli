## 2026-12-15 - Conversation archive writer and Claude and Codex capture
<!-- devlog-id: 2026-12-15-conversation-archive-writer-4730 -->

### Result

- Added the agent-memory archive library and thin agent-session call sites that
  record each turn's user prompt and final answer from Claude and Codex hook
  and notify payloads.

### Why / context

- A durable, append-only archive of what the user said and what the agent
  finally answered lets search tools and a later reconciler work from small,
  stable files instead of provider transcripts.

### Evidence

- The new crate's tests cover the fixture contract, capture, redaction, the
  spool, switches, concurrent writers and the monthly close; agent-session
  integration tests drive the real hook and notify commands.

### Links

- Issue #4730 and the conversation-archive-v1 spec under
  crates/agent-memory/docs/specs/.

### Follow-ups

- agy capture and send origin (#4731), the transcript reconciler and backfill
  (#4732), and an operator command for the monthly close.
