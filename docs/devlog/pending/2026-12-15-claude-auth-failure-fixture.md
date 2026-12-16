## 2026-12-15 - Exercise Claude quarantine without a publication broker
<!-- devlog-id: 2026-12-15-claude-auth-failure-fixture -->

### Result

- An isolated test router feeds a synthetic StopFailure through Claude hook
  ingestion and checks the incident in diagnose before a fenced same-account
  recheck.

### Why / context

- Terminal fallback alone cannot reliably produce structured failure evidence.
  The fixture is confined to debug unit tests and leaves daemon configuration
  unchanged.

### Evidence

- The default router must reject injection. The synthetic broker offers
  materialization without publication, so refusal must preserve quarantine and
  the runtime incarnation.

### Links

- [Fixture
  instructions](../../../crates/agent-session/docs/runbooks/auth-quarantine-acceptance.md)
