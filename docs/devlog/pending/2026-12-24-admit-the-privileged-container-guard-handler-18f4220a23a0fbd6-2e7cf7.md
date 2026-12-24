## 2026-12-24 - Admit the privileged container guard handler
<!-- devlog-id: 2026-12-24-admit-the-privileged-container-guard-handler-18f4220a23a0fbd6-2e7cf7 -->

### Result

- `agent-hook` accepts the `block-privileged-containers` runtime handler id.

### Why / context

- The runtime kit adds a guard that refuses `docker run` and `docker create`
  with `--privileged`. An unknown handler id makes `agent-hook` reject the
  whole policy bundle, so the id has to ship in a release first.

### Evidence

- The allowlist contract test failed with `handler-id-unsupported` before the
  change and passes after it. The spec parity tests keep the documented list
  and the compiled table equal.
