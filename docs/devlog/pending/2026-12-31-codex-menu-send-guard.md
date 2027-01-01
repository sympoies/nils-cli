## 2026-12-31 - Refuse literal sends into the open Codex selection menu
<!-- devlog-id: 2026-12-31-codex-menu-send-guard -->

### Result

- Unguarded literal-text sends to a Codex session whose pane shows the open
  /new worktree selection menu are refused before any paste or Enter with the
  new send-dialog-open error, and a send whose Enter opened the menu reports
  submission.open_dialog = selection-menu.

### Why / context

- The menu takes no typed text and its Enter answers the highlighted entry, so
  a plain send pasted the text into the menu where it was lost, then answered
  the menu with Enter and reported ok (issue #5624).

### Evidence

- Regression tests in crates/agent-session/tests/guarded_send/worktree_menu.rs
  cover the wide and narrow menu, a transcript quoting the menu above an
  ordinary composer, keys-only answers, and the opened-menu result; automatic
  mailbox wakes keep the existing send-composer-unobservable refusal, pinned by
  a new test.

### Links

- Refs #5624
