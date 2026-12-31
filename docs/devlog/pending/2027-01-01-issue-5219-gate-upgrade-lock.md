## 2027-01-01 - Protect active gates during host tool upgrades
<!-- devlog-id: 2027-01-01-issue-5219-gate-upgrade-lock -->

### Result

- Gates can share a host upgrade lock after admission and report a combined
  lock timeout with exit status 75.

### Why / context

- Releasing the entry lock after acquiring the main lock lets an upgrader queue
  ahead of new gates. Passing the main descriptor alongside the slot keeps
  protection through supervisor loss without leaking it to background helpers.

### Evidence

- On Linux, the gate resource suite passed and a live scope retained the lock
  after supervisor termination. Temporary files and a simulated clock covered
  contention and timeout.

### Links

- <https://github.com/sympoies/nils-cli/issues/5219>
