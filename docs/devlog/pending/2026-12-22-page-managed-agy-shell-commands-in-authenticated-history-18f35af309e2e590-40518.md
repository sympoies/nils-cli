## 2026-12-22 - Page managed agy shell commands in authenticated history
<!-- devlog-id: 2026-12-22-page-managed-agy-shell-commands-in-authenticated-history-18f35af309e2e590-40518 -->

### Result

- Managed agy history projects private command and output events even before
  the first transcript line.

### Why / context

- A transcript offset alone cannot distinguish events at the same boundary or
  keep them out of prompt evidence.

### Evidence

- Synthetic HTTP history and agy prompt receipt fixtures passed under cargo
  nextest.

### Links

- <https://github.com/sympoies/nils-cli/issues/5019>
