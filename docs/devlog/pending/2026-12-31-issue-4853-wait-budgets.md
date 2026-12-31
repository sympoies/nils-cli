## 2026-12-31 - Shorten queue waits in session and delivery tests
<!-- devlog-id: 2026-12-31-issue-4853-wait-budgets -->

### Result

- Session and forge tests keep real HTTP and subprocesses while using shorter
  wait budgets in the queue.

### Why / context

- Linux nightly and direct release validation retain the original waits. A
  release reusing merge group results relies on the last nightly run.

### Evidence

- Focused nextest JUnit measures the same tests with queue and full budgets.

### Links

- <https://github.com/sympoies/nils-cli/issues/4853>
