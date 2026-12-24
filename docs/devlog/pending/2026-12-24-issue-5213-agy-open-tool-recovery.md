## 2026-12-24 - agy sessions recover after a login expiry with open tool work
<!-- devlog-id: 2026-12-24-issue-5213-agy-open-tool-recovery -->

### Result

- After a matched agy login expiry with an open or late tool call, the next
  guarded send or mailbox wake replaces the worker once a strictly newer login
  exists, then writes its prompt once. Before, the bridge closed input for
  good.

### Why / context

- The replacement runs before the delivery key is claimed. A mailbox wake has
  one key per generation, so a refusal after the claim would block that wake
  even after the renewal. Commands left by the closed worker are ended only
  with proved descent; otherwise the send is refused with agy-worker-unsettled.

### Evidence

- Six new tests failed on the unfixed code with send-idle-unobservable or its
  wake and tracker equivalents. All 202 agy tests pass after the fix with
  retries off.

### Links

- <https://github.com/sympoies/nils-cli/issues/5213>
