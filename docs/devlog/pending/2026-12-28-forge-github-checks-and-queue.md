## 2026-12-28 - GitHub check selection and superseded merge groups
<!-- devlog-id: 2026-12-28-forge-github-checks-and-queue -->

### Result

- Merge and wait select the newest run per check name and app. GitHub merge can
  require names from the target branch. Superseded merge groups can receive a
  single cancellation request.

### Why / context

- Reopened pull requests can retain old suites. Base policy prevents a head
  from exempting itself. A complete queue read protects live group commits.

### Evidence

- Focused gate, merge and cancellation tests passed with opposite suite orders,
  provider base configuration and synthetic queue responses.

### Links

- Refs #5087, Refs #5168, Refs #5148
