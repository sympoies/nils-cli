## 2027-01-02 - Keep a Claude startup exit when the cleanup probe is inconclusive
<!-- devlog-id: 2027-01-02-issue-5630-claude-startup-exit -->

### Result

- A Claude account switch preserves `runtime-exited-during-startup` when a
  later tmux status check fails. Unverified cleanup still leaves `retry_safe`
  false.

### Why / context

- The verifier keeps checking for proof of shutdown after reading the provider
  exit marker. A later unknown status could overwrite that evidence. A missing
  tmux session alone still cannot prove that the process group stopped.

### Evidence

- The original fault failed once in ten account-switch suite runs with retries
  off. A synthetic second probe returning status 2 reproduced the mismatch in
  isolation before the fix. The isolated test and all 49 account-switch tests
  passed after the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5630>
