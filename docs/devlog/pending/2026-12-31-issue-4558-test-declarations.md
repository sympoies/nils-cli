## 2026-12-31 - Report shell test changes and recognize Python helpers
<!-- devlog-id: 2026-12-31-issue-4558-test-declarations -->

### Result

- Shell test files use the existing finding kinds. A statement reader follows
  quotes, here-documents and continuations, so a changed condition, a new skip
  and a test that is no longer called are reported.
- Optional test-addition and fixture-change rows describe real changes without
  covering a required finding.
- A new Python helper can support a new case that pytest collects under the
  same test root.
- A Python test keeps its removal row when its destination has different skips
  or is not known to be collected by pytest.
- An added line no longer asks for an assertion-change row because the hunk
  before it ends inside an assertion helper.

### Why / context

- A shell test name also appears as text and as an argument, so each kind of
  call is counted by itself.
- A line-based shell scan lost expected values that span lines and read a glob
  as an open comment, which hid every later change in the file.
- Shell moves are not matched, because an equal body does not prove that
  something still calls the function.

### Evidence

- The saved line-based version missed 22 losses in the shell table and matched
  seven Python destinations that pytest does not collect or that skip.
- The focused forge-cli run passed with 120 unit and 41 integration tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4558>
- <https://github.com/sympoies/nils-cli/issues/5251>
