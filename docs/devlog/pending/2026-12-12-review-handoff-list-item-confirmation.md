## 2026-12-12 - forge-cli review-handoff accepts list-item test-change confirmations
<!-- devlog-id: 2026-12-12-review-handoff-list-item-confirmation -->

### Result

- review-handoff test-change admission now also accepts the Test changes
  confirmed and Test-only evidence reproduced lines when they are published as
  Markdown list items (one leading dash or asterisk marker), in addition to the
  column-0 form; the confirmation digest still binds the immutable head/base
  comparison and the declaration section.

### Why / context

- The designated independent reviewer publishes a list-based passing report, so
  a correct confirmation rendered as a Markdown list item was rejected with
  test_changes_unconfirmed while the identical line at column 0 passed; the
  issue allowed either accepting the list-item form or a stricter diagnostic,
  and the list-based report format makes accepting it the better resolution.

### Evidence

- Tier A test-first: red was recorded before the fix (the new unit tests and
  extended integration checks failed with test_changes_unconfirmed on the
  list-item form). After the fix the unit suite test_integrity::tests passes
  86/86 and the integration suite pr_review_handoff::test_integrity passes
  26/26, and the local-fast CI gate passes with 2627 tests and no failures;
  wrong-digest and detector-skew diagnostics are unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4588>
