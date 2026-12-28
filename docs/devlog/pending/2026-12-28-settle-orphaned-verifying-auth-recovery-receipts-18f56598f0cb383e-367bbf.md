## 2026-12-28 - Settle orphaned verifying auth recovery receipts
<!-- devlog-id: 2026-12-28-settle-orphaned-verifying-auth-recovery-receipts-18f56598f0cb383e-367bbf -->

### Result

- A newer incident no longer orphans an earlier receipt still waiting on an
  interrupted verification read
- Orphaned verifying receipts settle as blocked with verification_interrupted,
  matching the selected-incident path

### Why / context

- A failover during the verification read can open a second incident; recovery
  tick served only the last matching incident and left the first stuck at
  verifying

### Evidence

- New fixtures: failover landing during a verification read, and a second
  incident after an interrupted verification

### Links

- Refs #4648
