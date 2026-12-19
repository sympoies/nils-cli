## 2026-12-20 - Run the agent-session tempdir probe under the nextest ci profile
<!-- devlog-id: 2026-12-20-issue-4767-tempdir-probe-ci-profile -->

### Result

- The agent-session tempdir probe job now runs its nextest selection under
  --profile ci, so the #4711 terminal_wrap isolation (threads-required =
  "num-cpus") applies to the probe run; --retries 0 is kept, so the probe stays
  retry-free.

### Why / context

- #4711 added an exclusive override for the guarded_send terminal_wrap tests
  only under the ci profile overrides. The probe workflow invoked the probe
  without --profile, so the probe ran the default profile at full parallelism
  and the terminal_wrap tests flaked with send-guard-observation-timeout under
  runner load (#4767, seen on PR #4766 run 49437700168). The local-fast
  workspace lane already passes --profile ci; only the CI probe job deviated.

### Evidence

- The acceptance assertion (the workflow passes --profile ci) was recorded red
  before the edit and passes after it. The probe self-test
  scripts/ci/tests/tempdir-leak-probe.test.sh passes, so the probe still fails
  on real tempdir leaks. The generated probe config captured from the real
  probe script carries the terminal_wrap threads-required = "num-cpus" override
  and the leak wrapper; the override filter binds the 7 terminal_wrap:: tests
  of the guarded_send target, including terminal_row_boundaries_submit_once. A
  minimal nextest project confirms the default-profile wrapper scripts still
  wrap tests under --profile ci and that the CLI --retries 0 overrides the ci
  profile retries = 1.

### Links

- <https://github.com/sympoies/nils-cli/issues/4767>
