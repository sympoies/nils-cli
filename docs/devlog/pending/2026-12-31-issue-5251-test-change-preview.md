## 2026-12-31 - Show nearby tests and write the reviewed declaration
<!-- devlog-id: 2026-12-31-issue-5251-test-change-preview -->

### Result

- Preview lists new tests with the nearest surviving test in text and JSON. The
  write-body option updates the live declaration using the same comparison and
  the validation rules of pr edit.

### Why / context

- Authors can reuse a nearby table and check an exact declaration before
  publishing it.

### Evidence

- The focused integrity and operation effect suite passed 130 unit and 49
  integration tests. Both regenerated shell completions passed syntax checks.

### Links

- <https://github.com/sympoies/nils-cli/issues/5251>
- <https://github.com/sympoies/nils-cli/issues/4558>
