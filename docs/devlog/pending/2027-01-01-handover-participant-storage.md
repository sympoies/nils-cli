## 2027-01-01 - Reserve handover storage independently for each pair
<!-- devlog-id: 2027-01-01-handover-participant-storage -->

### Result

- Keep a private decision document per pair and a bounded index for native
  fences. Managed access remains disabled.

### Why / context

- A complete scan and rollback need separate capacity. Damaged evidence must
  not prevent ordinary registry locks.

### Evidence

- Focused fixtures cover capacity, interruption, restart, downgrade and
  registry loss.

### Links

- Refs #5638
