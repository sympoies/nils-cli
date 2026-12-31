## 2027-01-01 - Remove one queued GitHub pull request with a verified receipt
<!-- devlog-id: 2027-01-01-issue-4017-pr-dequeue -->

### Result

- Added guarded pr dequeue for repair, base conflicts and release ordering. The
  receipt records the operator reason and the observed queue state.

### Why / context

- GitHub accepts a pull request ID without a head condition. The command checks
  the head before and after one attempt and reports possible replacement
  removal separately.

### Evidence

- Verified the command help and both generated completion snapshots against the
  built binary.

### Links

- <https://github.com/sympoies/nils-cli/issues/4017>
