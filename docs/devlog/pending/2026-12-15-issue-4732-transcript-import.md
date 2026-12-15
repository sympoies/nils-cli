## 2026-12-15 - Transcript readers and idempotent backfill importer for the conversation archive
<!-- devlog-id: 2026-12-15-issue-4732-transcript-import -->

### Result

- A self-contained transcript_import module in crates/agent-memory parses
  Claude, Codex and agy transcripts into archive rows (user prompt and final
  answer per turn; thinking, tool output, commentary, meta, compact-summary and
  sidechain rows excluded) and appends them idempotently under flock into
  `<role>/<YYYY-MM>.<host>.jsonl`.
- The module takes the redactor as a parameter and counts redactions per row;
  the agent-session call site and the reconciler are follow-ups.

### Why / context

- Claude deletes transcripts after 30 days, so history must be backfilled
  before it ages out (#4732).

### Evidence

- Fixture tests for each harness (agy is owned by #4731), thinking exclusion, rotated-file dedup, key
  parity with live rows, idempotent re-run, unowned and dry-run, and redaction
  failed against a stub and pass after the implementation.

### Links

- Refs #4732

### Follow-ups

- Bind row fields and the dedup key to the frozen v1 spec once it merges; wire
  agent-session archive import and the reconciler; skip closed .zst months when
  checking existing ids.
