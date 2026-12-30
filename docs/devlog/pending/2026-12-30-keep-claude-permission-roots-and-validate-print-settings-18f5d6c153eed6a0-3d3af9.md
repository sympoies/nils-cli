## 2026-12-30 - Keep Claude permission roots and validate print settings
<!-- devlog-id: 2026-12-30-keep-claude-permission-roots-and-validate-print-settings-18f5d6c153eed6a0-3d3af9 -->

### Result

- Claude launches preserve the original settings file path and require its
  inbound choice. One-shot runs check caller settings with the selected
  provider before launching.

### Why / context

- Relocating a file changes where slash-rooted deny rules apply. Claude Code
  can discard the entire settings source in print mode when a sibling has the
  wrong type.

### Evidence

- Five red assertions passed after the fix. With Claude Code 2.1.354 and a
  recording tmux fixture, six invalid inputs stopped before launch and four
  valid inputs reached launch.

### Links

- <https://github.com/sympoies/nils-cli/pull/5514>
