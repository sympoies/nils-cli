## 2026-12-24 - agy sessions recover after a login expiry with open tool work
<!-- devlog-id: 2026-12-24-issue-5213-agy-open-tool-recovery -->

### Result

- After a matched agy login expiry with an open or late tool call, the next
  guarded send or mailbox wake replaces the worker once a strictly newer login
  exists, then writes its prompt once. Before, the bridge closed input for
  good.

### Why / context

- A reload used to drop tool updates that arrived while the old worker was
  being closed, and then continued automatically. They now stop the
  continuation, and the next send first needs proof that the worker ended.
- The replacement runs before the delivery key is claimed. A mailbox wake has
  one key per generation, so a refusal after the claim would block that wake
  even after the renewal. Commands left by the closed worker are ended only
  with proved descent; otherwise the send is refused with agy-worker-unsettled.
- The renewal wait added for sympoies/nils-cli#5185 now reads provider output.
  A late tool update ends it at once instead of after up to 360 s.

### Evidence

- Six new tests failed on the unfixed code with send-idle-unobservable or its
  wake and tracker equivalents. The test for late work during a reload failed
  with a second, automatic prompt, and the test for late work during the
  renewal wait failed because input stayed busy. All agy tests pass after the
  fix with retries off.

### Links

- <https://github.com/sympoies/nils-cli/issues/5213>
