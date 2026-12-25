## 2026-12-25 - keep the agy quota group on each usage v1 window
<!-- devlog-id: 2026-12-25-issue-5207-agy-quota-group-windows -->

### Result

- Each agy window in GET /usage/v1 can now carry optional group and group_label
  fields (gemini/Gemini, claude_gpt/Claude and GPT, other/Other), ordered by
  group before the eight-window cap; Codex and Claude output is unchanged.

### Why / context

- agy reports two independent quota groups and usage v1 dropped the group, so a
  client could not tell them apart and showed only one; salon#1272 builds
  against the settled field names.

### Evidence

- Unit tests in crates/agent-session/src/usage/agy.rs and endpoint tests in
  tests/serve_usage_v1.rs with synthetic two-group fixtures; contract in
  crates/agent-session/docs/specs/serve-usage-v1.md.

### Links

- Refs #5207
