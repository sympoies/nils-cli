## 2026-12-27 - Record the isolated Claude account-switch prerequisite
<!-- devlog-id: 2026-12-27-issue-2954-claude-loopback-probe -->

### Result

- Document the two installed Claude probes and the offline guest needed for an
  account switch.

### Why / context

- An explicit endpoint disables account controls. Loopback TLS preserved the
  broker binding, then idle replacement stopped at Linux runtime verification.

### Evidence

- The fixed answer, structured authentication failure and supported source
  binding passed in separate checks. Two idle attempts returned
  runtime-identity-unavailable. Switch completion, release and draft protection
  remain unrun.

### Links

- <https://github.com/sympoies/nils-cli/issues/2954>
