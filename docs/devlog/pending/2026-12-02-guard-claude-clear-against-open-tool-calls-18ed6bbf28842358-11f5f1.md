## 2026-12-02 - Guard Claude clear against open tool calls
<!-- devlog-id: 2026-12-02-guard-claude-clear-against-open-tool-calls-18ed6bbf28842358-11f5f1 -->

### Result

- Plain Claude clear now refuses an open provider tool call using the same
  predicate as idle deletion.

### Why / context

- A stopped turn can retain an unfinished or stale tool-call marker; this
  guard also refuses stale markers until they are cleared.

### Evidence

- Dispatcher-based clear and delete tests cover verified turn-end closure;
  a synthetic waiting snapshot covers bare-clear refusal of an open call.

### Links

- <https://github.com/sympoies/nils-cli/issues/4369>
