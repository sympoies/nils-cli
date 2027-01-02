## 2027-01-02 - Cancel a live merge-group run after a required check fails
<!-- devlog-id: 2027-01-02-forge-cancel-live-required-failure -->

### Result

- GitHub run cancel accepts --failed-required-check with --merge-group and a
  reason for one live entry. The receipt identifies its PR and the failed
  check.

### Why / context

- A failed partition can still recover. Only a required failure linked to this
  commit and run attempt justifies releasing runners. Rechecking before a
  single cancel limits races with reruns.

### Evidence

- Fake provider tests cover queued and in-progress runs, changed attempts
  and an ambiguous write. The queued case reproduced the refusal before
  the fix.

### Links

- <https://github.com/sympoies/nils-cli/issues/5148>

### Follow-ups

- Live acceptance remains open.
