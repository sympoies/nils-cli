## 2026-12-08 - Admit the foreground bash limit handler
<!-- devlog-id: 2026-12-08-admit-the-foreground-bash-limit-handler-18ef09ca0cd7773e-c8155 -->

### Result

- Admitted `foreground-bash-limit` to the v1 handler allowlist: the compiled
  `RUNTIME_HANDLERS` map, the spec allowlist list, and the admission half of
  the allowlist contract test.

### Why / context

- The agent-runtime-kit `foreground-bash-limit` PreToolUse hook
  (sympoies/agent-runtime-kit#486) denies foreground Bash calls whose timeout
  exceeds the limit and points the agent to `run_in_background: true`. A
  handler id must be compiled into the agent-hook allowlist before the kit
  policy bundle can register it; unknown ids reject the whole bundle with
  `handler-id-unsupported`. This follows the `remote-ssh-advisory` precedent
  (#4208).

### Evidence

- `runtime_kit_handler_allowlist_admits_only_compiled_ids` admits
  `foreground-bash-limit` through validate and dispatch with a synthetic
  handler while still rejecting unknown ids; the spec-drift parity test keeps
  the documented list and the compiled map equal.

### Links

- <https://github.com/sympoies/agent-runtime-kit/issues/486>
