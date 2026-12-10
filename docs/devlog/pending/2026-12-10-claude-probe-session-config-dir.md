## 2026-12-10 - agent-session: Claude idle probe uses the session's config dir
<!-- devlog-id: 2026-12-10-claude-probe-session-config-dir -->

### Result

- The native claude agents --json idle probe (clear --wait-idle,
  --initial-prompt-file, delete --if-idle, the serve sampler) now reads only
  the session's own provider config dir; without one it runs with
  CLAUDE_CONFIG_DIR unset, never the caller's value or an empty string.
- Native idle refusals (session-status-unknown) now always carry probe:
  claude-agents and outcome with the unavailable reason (unmatched, malformed,
  timeout, ...), which clear's conversation-idle-timeout forwards.

### Why / context

- A caller whose own CLAUDE_CONFIG_DIR pointed at another account directory (or
  was empty) made the probe look in the wrong registry, so an idle session was
  unmatched and clear/delete refused with no reason (#4591).

### Evidence

- New test `a_session_without_its_own_config_dir_is_probed_in_the_default_registry`
  failed before the fix (`Err(Unmatched)` with the caller variable set to
  another directory) and passes after it; the native-probe refusal test now
  asserts `malformed` and `unmatched` outcomes.
