## 2027-01-01 - Fence native writers during a domain handover
<!-- devlog-id: 2027-01-01-handover-participant-fences -->

### Result

- Added local participant reservations and decisions, endpoint checks and
  native writer fences. Managed access remains disabled.
- Registry maintenance preserves reserved rows and brokers while unrelated
  writes and authentication alerts proceed. Replay repeats the directory sync.

### Why / context

- The relay alone can prove decision continuity. A participant must retain its
  prepared fence through an outage or restart, while a committed pair still
  needs automatic recovery disabled.

### Evidence

- The baseline resumed despite unreadable participant state and classified
  registry contention as a failed credential. The new fixtures cover native
  admission and replay across interrupted writes.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
