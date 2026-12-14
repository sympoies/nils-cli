## 2026-12-14 - forge-cli run cancel can cancel a current-head run with a stated reason
<!-- devlog-id: 2026-12-14-issue-4725-run-cancel-current-head -->

### Result

- run cancel gained --current-head --reason and --force-running; a queued or
  waiting current-head run is cancelled and the reason is commented on the PR.

### Why / context

- Maintainers need to free a runner pool for urgent work; the superseded-only
  fence refused every current-head run.

### Evidence

- Hermetic integration tests cover queued cancel with comment, in-progress
  refusal, and unchanged default behaviour.

### Links

- <https://github.com/sympoies/nils-cli/issues/4725>
