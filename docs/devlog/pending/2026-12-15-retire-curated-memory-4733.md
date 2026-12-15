## 2026-12-15 - Retire the curated memory CLI and prompt recall
<!-- devlog-id: 2026-12-15-retire-curated-memory-4733 -->

### Result

- The workspace retains a library for transcript imports and the archive
  specification. The old binary, publishing entry and shell completions are
  gone.

### Why / context

- The archive writer needs the package name. DSH mailbox notices still need
  their own prompt rule, and existing notes still need write protection.

### Evidence

- Hook and importer tests, the completion matrix audit and the publish-order
  audit pass.

### Links

- Refs #4733
