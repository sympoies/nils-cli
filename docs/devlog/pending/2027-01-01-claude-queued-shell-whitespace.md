## 2027-01-01 - Confirm queued Claude shell replies after whitespace removal
<!-- devlog-id: 2027-01-01-claude-queued-shell-whitespace -->

### Result

- A fresh Claude shell input can confirm a reply after the provider drops all
  whitespace immediately following the bang. Competing keyed, unkeyed and raw
  sends keep ambiguous receipts unknown.

### Why / context

- The queue can remove that prefix. Matching only the exact request missed
  delivery and could assign a shared input to the wrong receipt.

### Evidence

- Five synthetic shell receipt tests failed before the fix. All 18 focused
  tests then passed, including lookup and settlement after restart without
  further terminal input.

### Links

- <https://github.com/sympoies/nils-cli/issues/5498>
