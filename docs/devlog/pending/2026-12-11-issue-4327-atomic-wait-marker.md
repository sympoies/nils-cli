## 2026-12-11 - Publish the compaction wait marker atomically
<!-- devlog-id: 2026-12-11-issue-4327-atomic-wait-marker -->

### Result

- The keyed prompt's durable compaction wait marker now appears atomically with
  its per-boot token: Marker::begin() stages the token in a temporary file in
  the session directory and renames it into place, and a failed publish removes
  the staged file.
- Repeated begin() calls on a recorded wait stay the cheap, failure-free no-ops
  the pre-atomic-publish create-once guard provided: an early existence check
  returns Ok without writing, so the 250 ms compaction polls neither rewrite
  the marker nor abort an attempt on a transient I/O error.

### Why / context

- The marker file was created empty and its token written afterwards, while the
  boot recovery sweep walks the state directory in the background after the
  listener already serves. A sweep read inside that window mistook a live
  attempt's marker for a previous boot's remnant, so the attempt's delivery
  aborted as a spurious prompt-attempt-abandoned refusal; exactly-once was
  unaffected.

### Evidence

- New race test a_sweep_racing_marker_creation_never_abandons_the_attempt runs
  the real boot sweep concurrently with repeated marker creations: 6/6 red
  before the fix (the sweep abandoned the live claim), 10/10 waiting-module
  tests green after.
- Review repair for PR #4617 finding F1: the new repeat test
  a_second_begin_on_a_recorded_wait_writes_nothing failed on the pre-repair
  head (the second begin() republished the marker with a new inode) and passes
  with the existence-check fix; the waiting module is 11/11 green on the same
  tree, the race test included.

### Links

- <https://github.com/sympoies/nils-cli/issues/4327>
- <https://github.com/sympoies/nils-cli/pull/4617>
