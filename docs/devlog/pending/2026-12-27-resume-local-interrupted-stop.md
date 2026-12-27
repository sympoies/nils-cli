## 2026-12-27 - Resume local conversations after an interrupted stop
<!-- devlog-id: 2026-12-27-resume-local-interrupted-stop -->

### Result

- Claude and Codex can resume an account-bound conversation after independent
  runtime exit checks. The check and start report incomplete stop steps and
  identify the search scope for missing history. Resuming or restarting the
  replacement rechecks other writers without requiring source deletion.

### Why / context

- A stale broker or unfinished termination could block a stopped source. The
  private broker identity can supply a lost process boundary, but history and
  missing metadata alone cannot prove exit.

### Evidence

- Three CLI regression tests failed before the change. The focused runs passed
  22 provider tests, 331 resume library tests and 79 integration tests,
  including a writer appearing during preparation.
- A follow-up CLI test reproduced ten refusals across both providers and all
  five stop gaps. Each replacement now resumes by ID with the original source
  record unchanged.

### Links

- <https://github.com/sympoies/nils-cli/issues/4829>
