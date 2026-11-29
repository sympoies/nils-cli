## 2026-11-29 - Deterministic agent-session composer module tests
<!-- devlog-id: 2026-11-29-composer-module-deterministic -->

### Result

- The synthetic composer module now signals readiness before the sender starts
  and runs until the sender returns, replacing its fixed 10s deadline and 5s
  bridge timeout.

### Why / context

- The agent-session tempdir probe failed intermittently under load when the
  sender and the Node module raced each other (#4252).

### Evidence

- Red on main with an injected 11 s sender delay: the module failed with
  `module did not finish the synthetic offer`. Green with the fix under the
  same delay.
- `cargo test -p nils-agent-session --test guarded_send claude_notice::composer`
  passed 150 consecutive runs; before the readiness signal about 1 in 25 runs
  failed locally.
- `bash scripts/ci/nils-cli-checks-entrypoint.sh --local-fast` passed.
