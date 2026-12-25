## 2026-12-25 - agy managed sessions carry the operator self-update opt-out
<!-- devlog-id: 2026-12-25-issue-5222-agy-auto-update-opt-out -->

### Result

- The agy provider now carries AGY_CLI_DISABLE_AUTO_UPDATE to every agy process
  agent-session starts, so an operator can turn off agy self-updates for managed
  sessions. The value is forwarded verbatim, an empty or absent value is not
  forwarded, and no other inherited variable joins the cleared child
  environment. The switch follows the launching process even when the tmux
  server that hosts the sessions started earlier or later.

### Why / context

- The agy child environment is cleared to keep inherited app-data, credential
  and plugin configuration away from the provider, and that clearing also
  dropped the one switch an operator needs to stop agy replacing its own
  executable under a running session. The persisted launch-env allowlist could
  not carry the name, so the passthrough sits at the single child-command
  builder shared by the version probe, the acp --help flag probe, the models
  listing and the ACP provider, which makes every start path behave alike.
- That builder alone was not enough, and the first review found it. The bridge
  that spawns the ACP provider runs in a tmux pane, and a pane inherits the
  environment of the tmux server rather than of the launcher, so a server that
  outlived the setting handed the provider a stale value in both directions: an
  added switch never reached new sessions, and a removed one stayed active.

### Evidence

- The variable name and effect were confirmed against the agy 1.6.4 executable,
  which logs Auto-update disabled via environment variable in place of Spawned
  background update process when the value is true.
- RED: cargo nextest run -p nils-agent-session agy::policy_tests failed on the
  new assertion, the version probe saw the variable unset while the operator
  had set it to true, with the existing policy tests passing in the same run.
- RED, second round: a test that seeds a tmux server before changing the
  variable failed with the ACP provider reading unset while the operator had
  set it to true. The pane pin followed that red.
- The pin uses the same -e mechanism the runtime environment already applies to
  PATH, the managed account roster and the trust root, and is gated on the agy
  agent so no other agent's pane gains the assignment.
- GREEN after both fixes: the policy module passes with both new tests.

### Links

- <https://github.com/sympoies/nils-cli/issues/5222>
