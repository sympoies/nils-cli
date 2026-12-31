## 2026-12-31 - Append contract delta entries to an existing test-first record
<!-- devlog-id: 2026-12-31-test-first-evidence-record-delta -->

### Result

- test-first-evidence record-delta appends contract delta entries and
  production paths to an existing record with the same redaction, path
  normalization, and sorting as init. Repeated entries are not duplicated and
  every other field stays unchanged.

### Why / context

- init was the only writer of the contract delta, so a behavior found after the
  failing test was recorded meant an incomplete record or a forced re-init that
  lost recorded evidence.

### Evidence

- Integration tests append after recorded failing, final, and baseline evidence
  and compare every other field, match a direct init, and check that a missing
  record, a blank entry, and an empty call are refused without writing.

### Links

- <https://github.com/sympoies/nils-cli/issues/4334>
