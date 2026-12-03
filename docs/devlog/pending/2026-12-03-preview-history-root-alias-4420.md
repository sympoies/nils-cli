## 2026-12-03 - Match equivalent preview history roots
<!-- devlog-id: 2026-12-03-preview-history-root-alias-4420 -->

### Result

- Match Codex preview discovery roots by physical path while retaining
  provider, profile, and transcript identity checks.

### Why / context

- A configured path with a symlink component can resolve to the same history
  directory recorded by the runtime. Literal root comparison skipped preview
  selection caching for that session.

### Evidence

- The synthetic CLI regression returned the expected rows before the fix but
  failed to cache the selection. After the fix, equivalent roots cached the
  same selection and a retargeted link returned no history rows.

### Links

- <https://github.com/sympoies/nils-cli/issues/4424>
