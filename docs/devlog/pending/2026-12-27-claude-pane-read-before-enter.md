## 2026-12-27 - Require a pane read before structured Claude Enter
<!-- devlog-id: 2026-12-27-claude-pane-read-before-enter -->

### Result

- Both structured text routes withhold Enter while neither capture shows a pane.
  They read again until one does or the existing send deadline is near. A
  dialog-free unfamiliar layout still permits the first Enter after empty
  admission.

### Why / context

- A dialog can open after paste. Failed captures cannot exclude it. The paste
  may remain, so an unresolved receipt keeps its key and reports
  capture-failed.

### Evidence

- Injected failures produced one Enter before the fix and zero afterward on the
  guarded route. Both routes passed the replay test. The standalone dialog test
  passed 50 consecutive runs under bounded CPU load with retries disabled.

### Links

- <https://github.com/sympoies/nils-cli/issues/5102>
