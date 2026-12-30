## 2026-12-30 - Distinguish a reserved Claude ID from a conversation on restart
<!-- devlog-id: 2026-12-30-claude-restart-before-first-turn -->

### Result

- Before the first turn, relaunch can use the original explicit ID and
  arguments when a complete scan of the outgoing configuration proves the
  transcript absent.

### Why / context

- A reserved ID still needs writer exclusion even when no history can be
  restored. Turn evidence and uncertain scans keep the ordinary resume path.

### Evidence

- Four launch-argument regressions failed before the change. All 22 focused
  fixture tests passed afterward. Live provider validation remains pending.

### Links

- <https://github.com/sympoies/nils-cli/issues/5050>
