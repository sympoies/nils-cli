## 2027-01-01 - Admit Claude Code permission dialogs with the report hint footer
<!-- devlog-id: 2027-01-01-claude-permission-report-footer-5661 -->

### Result

- agent-session now admits single permission keys on Claude Code 2.1.354
  numbered and unnumbered MCP permission dialogs whose footer includes the
  report hint, with or without the amend hint and when wrapped across narrow
  rows.
- Both numbered and unnumbered permission dialog matchers share a strict closed
  ordered footer check ending with esc to cancel, and session-runtime-v1.md
  documents the updated footer contract.

### Why / context

- Claude Code 2.1.354 displays 'tab to amend · ctrl+x r to report unwanted
  prompt · esc to cancel' on panes of 71 columns or more (and drops 'tab to
  amend' while a 'Yes, and ...' option is selected), causing exact whole-row
  checks to refuse every key with permission-dialog-unobservable.

### Evidence

- Pre-fix red recorded via test-first-evidence on
  permission::fence::claude_permission_report_footer_admits_all_four_keys (all
  four keys refused with permission-dialog-unobservable on the captured
  80-column pane).
- Post-fix validation: 51/51 guarded_send permission tests pass, clippy clean
  (-D warnings), rustfmt clean, file-size-audit --strict pass,
  markdownlint-audit --strict pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/5661>
- <https://github.com/sympoies/nils-cli/issues/5587>
