## 2026-12-01 - ci: start the required Linux test beside full validation on merge groups (#4313)
<!-- devlog-id: 2026-12-01-issue-4313-test-parallel -->

### Result

- On a merge group the required Linux test job no longer needs full_validation;
  its last step polls for the final full_validation gate of the same run
  attempt (until 120 minutes after the job start) and still fails unless it succeeded for the exact
  commit, so a recovered hosted macOS runner retry no longer adds the Linux
  time to the queue check

### Why / context

- Two merge groups of a green change dropped from the queue after the 150 minute
  check timeout because test started only after the macOS retry finished

### Evidence

- full-validation-gate.test.cjs (53 passed, including polling, budget end,
  unsuccessful, absent, mismatched-gate and transient API error cases) and delivery-workflow.test.py
  pin the new shape; the queue-detection, merge-plan and macOS-capacity tests
  still pass; the workflow parses as YAML (actionlint is not installed here)
- Measure on the next two merge groups: enqueue time to the completion of each
  required check from the run's jobs, expected to be the longer of the Linux
  and macOS paths and below the 150 minute queue timeout with margin

### Links

- <https://github.com/sympoies/nils-cli/issues/4313>
