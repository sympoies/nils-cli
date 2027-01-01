## 2027-01-02 - Guard GitHub merge-queue rescue and record outcomes
<!-- devlog-id: 2027-01-02-guarded-merge-queue-rescue -->

### Result

- Added an explicit single-PR rescue with read-only preview, an expected-head
  guard and a digest-only receipt for confirmed and unknown outcomes.

### Why / context

- A blocked queue can delay an approved fix. Rescue requires current checks,
  exact approval, normal review safeguards and pull-request-only bypass
  authority.

### Evidence

- Fake-provider integration tests cover refusals, single-attempt recovery and
  the documented stop-on-error sequence.

### Links

- <https://github.com/sympoies/nils-cli/issues/4887>

### Follow-ups

- Live acceptance remains open. The operator runs full validation after the
  last confirmed merge.
