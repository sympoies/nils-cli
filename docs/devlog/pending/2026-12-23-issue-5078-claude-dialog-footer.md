## 2026-12-23 - Admit the current Claude permission dialog footer
<!-- devlog-id: 2026-12-23-issue-5078-claude-dialog-footer -->

### Result

- The out-of-fence guarded permission answer recognises the footer `tab to
  amend · esc to cancel` that Claude Code 2.1.354 draws, so a live dialog in a
  lower-case, amend-first footer is observable again instead of being refused
  with `permission-dialog-unobservable`.
- The bare `esc to cancel` footer that the same dialog draws while a `Yes, and
  ...` row is selected is recognised too, so the owner can still answer after
  moving the selection.

### Why / context

- The observation matched only rows whose leading text was `Esc to cancel`.
  Claude Code 2.1.354 lower cases the footer and leads with the amend hint, so
  the same dialog stopped matching while every other check still passed. Each
  new form is compared as a whole row rather than searched for, because this
  check decides whether a key press may answer a permission dialog and a false
  acceptance is worse than a refusal.

### Evidence

- cargo test -p nils-agent-session --test guarded_send claude_permission: 18
  passed. Each acceptance fixture was recorded red before its fix (exit 101,
  `permission-dialog-unobservable`) and passes titled and untitled; the
  pre-existing `Esc to cancel` fixtures and every refusal fixture are
  unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/5078>
