## 2026-12-14 - Run the guarded-send terminal_wrap tests exclusively in the nextest ci profile
<!-- devlog-id: 2026-12-14-issue-4704-terminal-wrap-exclusive -->

### Result

- A profile.ci override gives the agent-session guarded_send terminal_wrap::
  tests threads-required = num-cpus, so each runs with no other test in flight.
  Production budgets, the pane command timeout and the submitted-once and
  exact-text assertions are unchanged.

### Why / context

- The tests drive the real binary against a modeled tmux that is a Python
  script, so one send spawns dozens of short-lived interpreters. Under
  full-suite CPU contention an interpreter start can outlast the production 1 s
  pane read bound or the send budget, and the send fails with
  send-guard-observation-timeout or capture-failed. A serial test group does
  not help, because the contention comes from the rest of the suite. Raising
  the budgets through a test-only seam would touch several production constants
  and was rejected.

### Evidence

- Whole-package nextest ci-profile runs with retries 0: without the override 2
  of 3 runs failed a terminal_wrap test; with it 9 of 9 runs passed all 7
  terminal_wrap tests. Cost: about 100 s of extra wall time on the package,
  because the suite waits while the exclusive tests run.
  scripts/ci/nils-cli-checks-entrypoint.sh --local-fast passed.

### Links

- <https://github.com/sympoies/nils-cli/issues/4704>
