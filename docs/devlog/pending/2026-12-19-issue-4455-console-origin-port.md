## 2026-12-19 - Console fixtures let the daemon bind its own ephemeral port
<!-- devlog-id: 2026-12-19-issue-4455-console-origin-port -->

### Result

- The console_destination and console_origin test fixtures pass `--bind
  127.0.0.1:0` to the fixture daemon and read the actually bound URL from the
  `coordination/daemon-endpoint.json` file the daemon publishes after binding,
  instead of pre-selecting a loopback port.

### Why / context

- The old fixtures bound an ephemeral port, dropped the listener, and passed
  the address to the spawned daemon; on a busy runner another process could
  take the port in that window, the daemon then exited with EADDRINUSE, and the
  fixture connection wait succeeded against the squatter listening socket, so
  tests asserted product outcomes against a dead daemon (recorded in CI run
  47145220185, job 144391301416).

### Evidence

- The affected fixture module passes 15/15 across eight consecutive focused
  runs, including a hermetic rerun with inherited provider environment
  variables stripped and a rerun after the final lint fix; every run included
  the previously flaky
  `console_origin_missing_capability_has_no_fallback_post`.
- The repository local-fast gate (`bash
  scripts/ci/nils-cli-checks-entrypoint.sh --local-fast`) passed:
  nils-agent-session package checks including 4119/4119 package tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/4455>

### Follow-ups

- The same bind-then-handoff pattern remains in `start_resume_console.rs` and
  `admission.rs` `spawn_serve`; file a follow-up issue if either starts flaking
  with EADDRINUSE.
