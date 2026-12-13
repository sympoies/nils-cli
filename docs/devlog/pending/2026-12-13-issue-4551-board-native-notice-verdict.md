## 2026-12-13 - Report the Claude native notice verdict on the board and list
<!-- devlog-id: 2026-12-13-issue-4551-board-native-notice-verdict -->

### Result

- board and list --format json report a per-incarnation Claude native notice
  verdict from the same readiness check notice admission uses: not-attached
  with the recorded launch reason, mounted-not-ready with
  module-binding-mismatch or module-readiness-unavailable, or attached.
- The human board row renders the same verdict; sessions that never mounted a
  notice module and non-Claude sessions carry no verdict.

### Why / context

- After a provider upgrade, operators need to see which sessions need
  agent-session restart without sending a notice; the board previously
  projected only the not-attached launch state, so mounted-but-not-ready
  sessions were invisible.

### Evidence

- New integration test
  the_board_and_list_report_the_native_notice_verdict_per_incarnation is red on
  the baseline commit and green with the change; it pins the board read as
  write-free and leaks no module paths or contents.
- Full nils-agent-session suite: 3963/3965 pass; the two create_claude_session
  account-projection failures reproduce identically on the pristine baseline
  (host environment, not a regression).

### Links

- <https://github.com/sympoies/nils-cli/issues/4551>
