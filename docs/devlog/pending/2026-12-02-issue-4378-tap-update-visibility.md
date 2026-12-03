## 2026-12-02 - Surface failed Homebrew tap updates
<!-- devlog-id: 2026-12-02-issue-4378-tap-update-visibility -->

### Result

- Report tap workflow failures and identify failed jobs in the release run.

### Why / context

- A successful dispatch alone does not prove that the formula was committed
  after the tap tests.

### Evidence

- Synthetic workflow fixtures cover cancelled and successful tap runs. The
  baseline failure was reproduced after implementation.

### Links

- <https://github.com/sympoies/nils-cli/issues/4378>
