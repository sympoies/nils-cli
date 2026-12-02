## 2026-12-02 - Guard Claude clear against open tool calls
<!-- devlog-id: 2026-12-02-guard-claude-clear-against-open-tool-calls-18ed6bbf28842358-11f5f1 -->

### Result

- Plain Claude clear refuses an open provider tool call using the same
  predicate as idle deletion.

### Why / context

- A stopped turn can retain a genuinely unfinished tool call.

### Evidence

- Dispatcher-based clear and delete regression tests exercise completed and
  open calls.

### Links

- <https://github.com/sympoies/nils-cli/issues/4369>
