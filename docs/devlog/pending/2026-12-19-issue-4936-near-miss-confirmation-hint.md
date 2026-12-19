## 2026-12-19 - forge-cli review-handoff explains near-miss test-change confirmations
<!-- devlog-id: 2026-12-19-issue-4936-near-miss-confirmation-hint -->

### Result

- review-handoff test-change admission now explains a refused confirmation
  placement: the test_changes_unconfirmed detail restates that the confirmation
  must stand on its own line (only an optional leading dash or asterisk marker,
  nothing else on the line), and when a report line carries the current
  confirmation digest inside other text the refusal names the near miss with
  its 1-based line number; acceptance stays exactly as strict as before.

### Why / context

- three approved reviews on the same head carried the current digest but
  embedded it in other prose, and the refusal printed the expected line without
  saying the line must stand alone, so the operator first suspected the
  deleted-test declaration rows and spent an extra round trip; the strict line
  parse itself is correct and unchanged.

### Evidence

- Tier A test-first: red recorded before the fix (the new unit test feeding the
  three observed near-miss shapes failed on unfixed main with the
  placement-hint assertion). After the fix the unit test passes and the
  test_integrity suite passes 93/93; the local-fast CI gate runs against the
  final change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4936>
