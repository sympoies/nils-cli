## 2026-12-28 - GitHub check selection and superseded merge groups
<!-- devlog-id: 2026-12-28-forge-github-checks-and-queue -->

### Result

- Merge and wait select the newest Actions run per check name, app, workflow
  and event. GitHub merge rejects malformed base check settings. Superseded
  merge groups can receive a single cancellation request even when another
  queue entry has no group commit yet.

### Why / context

- Reopened pull requests can retain old suites, but different workflows can
  share a job name, and so can jobs of one workflow run. Runs that are not
  provably reruns of one job stay separate. Base policy prevents a head from
  exempting itself. A complete queue read protects live group commits.

### Evidence

- Focused gate, merge and cancellation tests passed with opposite suite orders,
  distinct workflows and triggers, same-name jobs in one suite, invalid base
  sections and synthetic queues with null, missing and malformed commits.

### Links

- Refs #5087, Refs #5168, Refs #5148
