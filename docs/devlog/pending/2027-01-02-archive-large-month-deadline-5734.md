## 2027-01-02 - Test the large-month archive hook without its deadline
<!-- devlog-id: 2027-01-02-archive-large-month-deadline-5734 -->

### Result

- The large-month archive test stops the hook during the month scan instead of
  relying on the 150 ms deadline. It counts only complete spool receipts. A
  second test checks that rows are in the spool before the month is touched.
  The hook is unchanged.

### Why / context

- Delaying one step at a time showed that a row is lost only when a step before
  its complete receipt outlasts the deadline. The month scan runs later and
  cannot lose it. That early loss is the documented best-effort contract. The
  old test also counted an unfinished temporary file as a saved row. The CI job
  did not record which step was slow.

### Evidence

- A 400 ms delay in each of five early steps lost the row in 5 of 5 runs, and a
  delay after the receipt kept it in 5 of 5. The original assertion failed with
  the CI message under one such delay. The new test passed 20 of 20 repeats
  without retries on macOS.

### Links

- <https://github.com/sympoies/nils-cli/issues/5734>
