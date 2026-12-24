## 2026-12-24 - Keep a merge group queued while its macOS job waits for a runner
<!-- devlog-id: 2026-12-24-issue-4807-queue-gate-wait -->

### Result

- The required test job waits 210 minutes for the final gate, not 120. Its
  timeout is 220 minutes, and the merge queue status check timeout has to be
  240.
- A full-validation job that fails in its own step ends the wait at once. A
  set-up failure or a capacity cancellation still waits for the retry plan.
- A wait that runs out names the jobs still waiting or running and says that no
  test failed.

### Why / context

- With no hosted macOS runner, one self-hosted runner serves every queued group
  in turn, so later groups passed 120 minutes while no test had failed.

### Evidence

- Four of the new gate wait cases failed before the change.

### Links

- <https://github.com/sympoies/nils-cli/issues/4807>
