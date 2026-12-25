## 2026-12-25 - List the account state serve recorded, not the caller environment
<!-- devlog-id: 2026-12-25-5120-list-adopts-serve-brokers -->

### Result

- agent-session list adopts the broker argv serve recorded in the owner-private
  state dir, so a bound session reports bound from a systemd user service as
  well as from a login shell.

### Why / context

- Only account, resume, restart and auto-resume adopted that record. list
  reported the durable binding it had already decoded as unsupported whenever
  the caller had no broker variable, so schedulers read a confirmed account
  change as unconfirmed.

### Evidence

- Regression test crates/agent-session/tests/list_serve_brokers.rs failed
  before the change with state unsupported and supported false for a bound
  Codex session, and passes after; the no-record case still reports unsupported
  and list never runs the recorded broker command.

### Links

- <https://github.com/sympoies/nils-cli/issues/5120>
