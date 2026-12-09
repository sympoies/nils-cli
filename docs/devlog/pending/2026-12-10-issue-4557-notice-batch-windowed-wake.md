## 2026-12-10 - agent-session notice-batch and windowed mailbox wake
<!-- devlog-id: 2026-12-10-issue-4557-notice-batch-windowed-wake -->

### Result

- agent-session notice-batch submits several display-only notices as one
  guarded wake; history pages and the live stream show one row per item with
  its own kind, body and created_at, and repeated item ids are skipped per
  session. A resend that settles without a wake still checks the expected
  runtime and provider session, and a keyed resend after an interrupted id
  write settles instead of being refused.
- message audit advertises notice-batch-v1. routine_interval_seconds accepts 0
  or 60..3600 seconds, and only progress and report mail waits for the window;
  handoff, uncategorized, blocker and decision wake at once and report the
  pending routine counts.

### Why / context

- Each notice or routine mailbox wake cost one model turn, so an orchestrator
  sending informational items paid per message instead of per window.

### Evidence

- Acceptance tests cover one submission and three rows, a busy refusal that
  records nothing, repeated key and item ids, the audit capability, and a 900
  second window; see the PR test plan. Review regressions cover the settle
  identity guards, the interrupted id write, concurrent id writers and the
  expansion item cap.

### Links

- <https://github.com/sympoies/nils-cli/issues/4557>
