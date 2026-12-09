## 2026-12-09 - Opt-in self-hosted macOS runner for full validation
<!-- devlog-id: 2026-12-09-self-hosted-macos-runner -->

### Result

- The repository variable NILS_MACOS_RUNNER moves the full-validation macOS
  jobs to another runner; unset keeps the hosted labels.
- Capacity classification follows the selected labels, so a self-hosted run has
  the same result and single retry. Self-hosted jobs never save the cargo
  cache.

### Why / context

- Hosted macOS capacity blocked release-candidate merge groups although no test
  failed.
- Workflow conditions cannot stop a pull request from naming the label in its
  own workflow edit; the fork approval setting and the runner lifecycle remain
  required controls.

### Evidence

- Capacity and delivery-workflow contract tests failed before the change and
  pass after it; actionlint 1.7.12 accepts the workflow. No self-hosted run has
  executed yet.

### Links

- <https://github.com/sympoies/nils-cli/issues/4533>

### Follow-ups

- Verify a release-candidate merge group on a registered runner.
