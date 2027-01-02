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

- The focused integrity and operation effect suite passed 132 unit and 49
  integration tests. Both regenerated shell completions passed syntax checks.
- The first draft compared every new test with every surviving test. For 8000
  new tests that took 56 seconds in a debug build, and grouping by file and
  scope takes 43 milliseconds or less with the same answers.
- Review found that a write could delete text after a nested fenced example or
  fill a section hidden in an HTML comment, and that a platform attribute hid a
  Rust test. Each case now has a test.

### Links

- <https://github.com/sympoies/nils-cli/issues/5251>
- <https://github.com/sympoies/nils-cli/issues/4558>
