## 2026-12-22 - Claude checks for edits across paragraph breaks
<!-- devlog-id: 2026-12-22-claude-wrapped-prompt-comparison -->

### Result

- Both structured routes check visible rows after blank lines before pressing
  Enter. Ambiguous wraps still permit one initial Enter after empty admission.

### Why / context

- A blank continuation hid later owner edits by invalidating the entire
  comparison. Retry and cleanup still require stronger ownership evidence.

### Evidence

- A synthetic three-row prompt with an owner suffix received Enter before the
  repair. Paired physical and joined panes exercise drawn wraps, indentation,
  internal spaces, final whitespace and hook confirmation.

### Links

- Refs #4678
