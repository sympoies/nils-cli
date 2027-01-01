## 2027-01-01 - Keep durable native evidence for every resume launch
<!-- devlog-id: 2027-01-01-resume-launch-evidence -->

### Result

- Each agent-session resume saves the prior record, the prior broker and the
  new launch before anything can publish that launch, consumes a not-spawned
  marker on the only native spawn path, and settles the attempt at most once
  from proof.
- A resume after a restored or record-only failure can prove the older broker
  stopped on macOS in the same boot. Before, it was refused with
  `coordination-runtime-unverified`.
- A kept record whose launch provably never ran carries the launch-specific
  never-launched marker, so the next resume can replace it.

### Why / context

- A handover must not start from a session whose earlier resume has no known
  result. The session record alone cannot show that, because each failure
  rewrites or restores it.
- Evidence that cannot be saved leaves the attempt unproved and never fails the
  resume. A release that does not know the evidence leaves a gap, which only a
  fully recorded successful resume ends.

### Evidence

- Deterministic tests stop a resume at every write boundary, with and without
  unread mail, and cover lost evidence writes, owner recovery, a changed boot
  ID and an older release.
- A focused macOS CI step runs the same tests, including the same-boot
  replacement.

### Links

- <https://github.com/sympoies/nils-cli/issues/5638>
