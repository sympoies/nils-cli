## 2026-12-25 - agy managed sessions carry the operator self-update opt-out
<!-- devlog-id: 2026-12-25-issue-5222-agy-auto-update-opt-out -->

### Result

- The agy provider now forwards AGY_CLI_DISABLE_AUTO_UPDATE from the
  agent-session environment to every agy process it starts, so an operator can
  turn off agy self-updates for managed sessions. The value is forwarded
  verbatim, an empty or absent value is not forwarded, and no other inherited
  variable joins the cleared child environment.

### Why / context

- The agy child environment is cleared to keep inherited app-data, credential
  and plugin configuration away from the provider, and that clearing also
  dropped the one switch an operator needs to stop agy replacing its own
  executable under a running session. The persisted launch-env allowlist could
  not carry the name, so the passthrough sits at the single child-command
  builder shared by the version probe, the acp --help flag probe, the models
  listing and the ACP provider, which makes every start path behave alike.

### Evidence

- The variable name and effect were confirmed against the agy 1.6.4 executable,
  which logs Auto-update disabled via environment variable in place of Spawned
  background update process when the value is true.
- RED: cargo nextest run -p nils-agent-session agy::policy_tests failed on the
  new assertion, the version probe saw the variable unset while the operator
  had set it to true, with the 13 existing policy tests passing in the same
  run.
- GREEN after the fix: the policy module and the full agy module pass; two
  unrelated tmux timing tests failed once under the parallel run and passed on
  rerun.

### Links

- <https://github.com/sympoies/nils-cli/issues/5222>
