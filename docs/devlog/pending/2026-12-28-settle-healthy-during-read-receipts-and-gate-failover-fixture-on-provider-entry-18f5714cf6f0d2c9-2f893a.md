## 2026-12-28 - settle healthy-during-read receipts and gate failover fixture on provider entry
<!-- devlog-id: 2026-12-28-settle-healthy-during-read-receipts-and-gate-failover-fixture-on-provider-entry-18f5714cf6f0d2c9-2f893a -->

### Result

- recovery pre-pass now settles verifying receipts on recovered/healthy
  incidents as recovered_in_place, mirroring the selected path, instead of
  skipping non-auth_failed incidents
- failover-during-verification fixture now synchronizes on provider entry,
  changes the binding during the read, and asserts a single read with the new
  incident preserved

### Why / context

- review of PR #5442 (F1) found a receipt stuck verifying after a healthy
  observation during the read; (F2) the previous fixture wrote
  candidate_preflight directly and passed without the fix

### Evidence

- `auth_recovery_healthy_during_verification_read_keeps_recovered_outcome`
  fails on the pre-pass with the `auth_failed` guard (receipt stays
  `verifying`) and passes with the health-aware settle.
- `auth_recovery_failover_during_verification_read_reaches_terminal_state`
  fails on the pre-PR `recovery.rs` (no pre-pass) and passes with the fix.
- Full auth suite: 113/113 pass.

### Links

- Refs #4648
