## 2026-12-26 - Let the notice clear fixture poll a file that is being written
<!-- devlog-id: 2026-12-26-issue-4949-poll-partial-ready-json -->

### Result

- In the end-only order, the fixture claude-notice-clear.mjs polls again when
  ready.json is not complete JSON yet. The limit of 500 polls is unchanged, and
  a file that is still incomplete at the last poll fails the test with a
  message that says so.

### Why / context

- The module writes ready.json in place while the fixture reads it every 2 ms,
  so a poll can read an empty or half-written file. The tempdir probe job has
  no retries, so each hit cost a full rerun.

### Evidence

- With a temporary write that leaves the file empty or half-written for 50 ms,
  the test fails without the change with the error seen in CI, and passes 5 of
  5 times with it.

### Links

- <https://github.com/sympoies/nils-cli/issues/4949>
