## 2026-12-27 - the attach subcommand attaches from a shell inside tmux
<!-- devlog-id: 2026-12-27-issue-5257-attach-subcommand-drops-tmux -->

### Result

- agent-session attach spawns its tmux client without TMUX in the child
  environment, so the subcommand attaches instead of being refused as a nested
  client when it is run from a shell that already runs inside tmux. The argv,
  the read-only -r flag and the bridge check are unchanged.

### Why / context

- Issue #5257, second half. The first half fixed the command string the daemon
  emits for a paste target; the subcommand builds its own tmux attach-session
  client and inherits the caller's environment, so the same refusal reached
  anyone who ran agent-session attach <session> from inside tmux. Dropping the
  one inherited variable that causes the refusal keeps the fix at the process
  boundary rather than rewriting argv.

### Evidence

- New crates/agent-session/tests/attach_environment.rs drives attach through to
  the spawned process with a stub tmux binary and records both the child
  environment and the argv it received. It reported TMUX_SET before the fix and
  TMUX_UNSET after.
- The repository local-fast gate (bash scripts/ci/nils-cli-checks-entrypoint.sh
  --local-fast) passed on the fix branch.

### Links

- Issue #5257
