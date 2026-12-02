## 2026-12-03 - Wait for release fold required jobs
<!-- devlog-id: 2026-12-03-wait-for-release-fold-required-jobs-18ed7e1486a2fc50-1362 -->

### Result

- Fold admission reads required jobs from their publishing workflows and waits
  for pending jobs with bounded backoff.

### Why / context

- The required tempdir probe belongs to a separate workflow, so reading only
  CI jobs could never find it.

### Evidence

- Synthetic provider admission tests cover two workflows, pending success,
  failure, and timeout.

### Links

- <https://github.com/sympoies/nils-cli/issues/4232>
