## 2027-01-02 - Verified review handoff writes and retries
<!-- devlog-id: 2027-01-02-issue-4884-verify-handoff-writes -->

### Result

- Assignment, surrender and recovery recheck lifecycle eligibility before
  posting. Write results identify the verified event and its original provider
  time.

### Why / context

- Later observations can advance the tip. A confirmed retry must match the
  original predecessor, authority and event without repeating the ownership
  change.

### Evidence

- All 230 review handoff integration tests passed. Lost takeover replies with
  retained and aged-out evidence produced one POST and one generation increase
  each.

### Links

- <https://github.com/sympoies/nils-cli/issues/4884>
