## 2027-01-02 - Verified review handoff writes and retries
<!-- devlog-id: 2027-01-02-issue-4884-verify-handoff-writes -->

### Result

- Assignment, surrender and recovery recheck lifecycle eligibility before
  posting. Write results identify the verified event and its original provider
  time. After a lost reply, a failed read-back leaves persistence unknown.
  The error includes the candidate digest and only the read-back error code
  as its cause.

### Why / context

- Later observations can advance the tip. A confirmed retry must match the
  original predecessor, authority and event without repeating the ownership
  change.
- A queued POST could run after the head or ledger tip changed. Handoff
  writes now use a single attempt so every new POST requires fresh checks.

### Evidence

- An isolated assignment persisted before a lost reply and a partial read.
  Replay returned the original digest and timestamp with one stored event.
- Lost takeover replies with retained and aged-out evidence produced one POST
  and one generation increase each.

### Links

- <https://github.com/sympoies/nils-cli/issues/4884>
