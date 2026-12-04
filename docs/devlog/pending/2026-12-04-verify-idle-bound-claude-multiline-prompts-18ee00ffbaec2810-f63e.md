## 2026-12-04 - Verify idle-bound Claude multiline prompts
<!-- devlog-id: 2026-12-04-verify-idle-bound-claude-multiline-prompts-18ee00ffbaec2810-f63e -->

### Result

- Idle-bound Claude prompts use a bracketed paste and verify composer rows
  before submission.

### Why / context

- Terminal paste mode and the complete composer must be observable before a
  multiline prompt can be safely submitted.

### Evidence

- Synthetic idle-boundary tests and a real tmux transport probe.

### Links

- <https://github.com/sympoies/nils-cli/issues/4457>
