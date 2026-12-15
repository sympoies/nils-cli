## 2026-12-15 - Verify Claude account switch replacements
<!-- devlog-id: 2026-12-15-verify-claude-account-switch-replacements-18f1521bea5e7e52-373f08 -->

### Result

- A Claude account switch checks the live tmux pane after launch and keeps a
  failed account intent for explicit recovery. A matching exit ends the
  starting phase.

### Why / context

- The binding and launch gate could succeed even when the replacement exited
  immediately. A stale starting phase then hid the stopped session from
  recovery tools.

### Evidence

- The queued switch fixture reproduced the lost intent before the fix. Focused
  nextest coverage passed for live replacement, disappearance, explicit resume,
  uncertain probes and late exits.

### Links

- <https://github.com/sympoies/nils-cli/issues/4769>
