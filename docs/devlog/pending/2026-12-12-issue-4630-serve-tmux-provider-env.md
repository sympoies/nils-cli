## 2026-12-12 - tmux fixtures consume the provider-env transport
<!-- devlog-id: 2026-12-12-issue-4630-serve-tmux-provider-env -->

### Result

- claude_live_tmux now consumes the private provider-env transport in
  new-session, mirroring startup/held-launch.sh, so live claude-session test
  launches complete the handshake under ambient provider keys.
- Shared PROVIDER_ENV_CONSUME constant in serve/tests/startup_fixtures.rs;
  fixture_tmux deduped onto it with a byte-identical generated script;
  serve/tests.rs held at its file-size baseline.
- Audited every other serve/tests.rs tmux fixture builder named in the issue:
  none launches a claude session without consuming; full nils-agent-session
  suite green under a deterministic key set (3952/3952) and the local-fast gate
  passes with keys set and stripped.

### Why / context

- Keyed dev/agent hosts fail-fasted the local-fast gate at
  serve::tests::account_cli_claude_switch_queues_busy_refuses_and_restarts_idle
  with "provider environment was not consumed"; CI runners carry no keys.
  Issue #4630 tracks this; #4629 recommended the follow-up fixture audit.

### Evidence

- test-first-evidence record: RED on the named test under the deterministic key
  set, GREEN after the fix; local-fast gate green with keys set and stripped;
  file-size audit strict pass.

### Links

- <https://github.com/sympoies/nils-cli/issues/4630>
- <https://github.com/sympoies/nils-cli/pull/4629>
