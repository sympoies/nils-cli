## 2026-12-31 - agent-session: admit quiet Codex systemError wakes and show quiet state on board (#5585)
<!-- devlog-id: 2026-12-31-agent-session-codex-quiet-wake-board-5585 -->

### Result

- Aligned quiet Codex mailbox wake probing with guarded send so
  codex_progress_quiet admits bound conversations verified idle or systemError
  at an empty composer while continuing to refuse active turns, open tool
  calls, busy panes, unsent drafts, and unavailable probes.
- Updated agent-session board text rendering to display quiet(since
  <quiet_since>) instead of plain working for codex_progress_quiet sessions,
  and updated turn-state-contract.md and session-board-v1.md.

### Why / context

- Daemon mailbox records for #5585 showed quiet wake attempts refusing with
  prompt-submission-refused:coordination-notification-superseded before
  claiming a generation while a guarded send succeeded one second later, and
  board text output hid the quiet diagnostic behind plain working.

### Evidence

- Pre-fix red recorded with test-first-evidence (3/3 new tests failed);
  post-fix targeted nextest passed (12/12); local-fast validation gate run on
  final tree.

### Links

- Refs #5585
