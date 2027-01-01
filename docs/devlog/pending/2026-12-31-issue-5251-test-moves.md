## 2026-12-31 - Match complete test moves and verify consolidation tables
<!-- devlog-id: 2026-12-31-issue-5251-test-moves -->

### Result

- The detector pairs unique, enabled test moves and checks each consolidation
  target at the reviewed head. The preview and check list every covered
  removal.

### Why / context

- Authors can reorganize tests without hiding a loss of assertions or an
  unrelated deletion.

### Evidence

- The focused test-integrity suite passed 114 unit and 26 integration tests,
  including multiline literals, class parameters and nested Rust macro input.

### Links

- <https://github.com/sympoies/nils-cli/issues/5251>
