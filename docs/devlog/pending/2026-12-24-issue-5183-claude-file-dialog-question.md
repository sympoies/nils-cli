## 2026-12-24 - Admit Claude file permission dialogs through the guarded path
<!-- devlog-id: 2026-12-24-issue-5183-claude-file-dialog-question -->

### Result

- The out-of-fence guarded permission answer recognises the question rows of
  Claude Code 2.1.354 file creation, edit and overwrite dialogs, which were
  refused with `permission-dialog-unobservable`.

### Why / context

- These questions name the action and the file, so equality with a fixed row
  cannot match them. The whole row must be one of three forms with a file name
  in the middle; text that only contains a question stays refused. A question
  that wraps onto a second row in a narrow pane is still refused.

### Evidence

- cargo test -p nils-agent-session --test guarded_send claude_permission: 23
  passed. The create, edit and overwrite fixtures were each recorded red before
  the fix (exit 101, `permission-dialog-unobservable`).

### Links

- <https://github.com/sympoies/nils-cli/issues/5183>
